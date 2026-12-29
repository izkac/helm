//! The bounded, workspace-global undo stack: ordering, limits and eviction choice.
//!
//! Pure data shared by journal replay and the engine. It never touches the
//! journal or a provider; callers make every change durable first.

use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::sync::Arc;

use quickthorn_api::JobId;
use quickthorn_vfs::{MutationProof, VPath};

use crate::journal::RecoveredUndo;
use crate::undo::{
    BackupOwnership, EffectPath, ProviderIdentity, UndoEffect, UndoReceipt, UndoUnavailable,
};

/// Barrier reason when one job's overwrite backups exceed the undo byte budget.
pub const UNDO_BACKUP_LIMIT_REASON: &str =
    "Undo is unavailable: the replaced files are larger than the undo backup limit";

/// Bounds on the undo stack: entry count and journal-owned backup bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UndoLimits {
    max_steps: NonZeroUsize,
    max_backup_bytes: u64,
}

impl UndoLimits {
    /// 20 steps and 512 MiB of overwrite backups.
    pub const DEFAULT: Self = Self {
        max_steps: match NonZeroUsize::new(20) {
            Some(steps) => steps,
            None => NonZeroUsize::MIN,
        },
        max_backup_bytes: 512 * 1024 * 1024,
    };

    pub const fn new(max_steps: NonZeroUsize, max_backup_bytes: u64) -> Self {
        Self {
            max_steps,
            max_backup_bytes,
        }
    }

    pub const fn max_steps(self) -> NonZeroUsize {
        self.max_steps
    }

    pub const fn max_backup_bytes(self) -> u64 {
        self.max_backup_bytes
    }
}

impl Default for UndoLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// One live stack entry: a ready receipt, a barrier, or a receipt being consumed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StackEntry {
    state: RecoveredUndo,
    /// Bytes held by this entry's journal-owned overwrite backups. Receipts
    /// recorded before sizes were journaled count as 0.
    backup_bytes: u64,
}

impl StackEntry {
    pub(crate) fn ready(receipt: UndoReceipt, backup_bytes: u64) -> Self {
        Self {
            state: RecoveredUndo::Ready(receipt),
            backup_bytes,
        }
    }

    pub(crate) fn barrier(descriptor: UndoUnavailable) -> Self {
        Self {
            state: RecoveredUndo::Unavailable(descriptor),
            backup_bytes: 0,
        }
    }

    pub(crate) fn state(&self) -> &RecoveredUndo {
        &self.state
    }

    pub(crate) fn backup_bytes(&self) -> u64 {
        self.backup_bytes
    }

    /// `(source job, submission sequence)` naming this entry in the journal.
    pub(crate) fn key(&self) -> (u64, u64) {
        match &self.state {
            RecoveredUndo::Ready(receipt)
            | RecoveredUndo::Spent(receipt)
            | RecoveredUndo::Consuming { receipt, .. } => {
                (receipt.source_job_id().get(), receipt.submission_sequence())
            }
            RecoveredUndo::Unavailable(descriptor) => (
                descriptor.source_job_id().get(),
                descriptor.submission_sequence(),
            ),
            RecoveredUndo::Empty => (0, 0),
        }
    }

    fn sequence(&self) -> u64 {
        self.key().1
    }

    /// The receipt of a ready or consuming entry.
    pub(crate) fn receipt(&self) -> Option<&UndoReceipt> {
        match &self.state {
            RecoveredUndo::Ready(receipt) | RecoveredUndo::Consuming { receipt, .. } => {
                Some(receipt)
            }
            _ => None,
        }
    }
}

/// Exact overwrite backups a receipt's inverse would restore.
pub(crate) fn receipt_backups(receipt: &UndoReceipt) -> impl Iterator<Item = &BackupOwnership> {
    receipt.effects().iter().filter_map(|effect| match effect {
        UndoEffect::Replaced { backup, .. } => Some(backup),
        UndoEffect::MovedCrossVolume {
            backup: Some(backup),
            ..
        } => Some(backup),
        _ => None,
    })
}

/// Sorted `(EffectPath, MutationProof)` entries from every `Ready`/`Consuming`
/// receipt currently on the stack, ordered by `target.path().segments()` so
/// prefix queries (`path_covers(root, target)`) scan only the contiguous
/// matching slice in `O(log E + matches)`.
#[derive(Debug, Clone)]
struct PreservedTargetIndex {
    entries: Vec<(EffectPath, MutationProof)>,
}

/// Cached plan/provider readiness check for the current top receipt so
/// repeated status polls never clone the receipt or rebuild its reverse plan.
#[derive(Debug, Clone)]
struct CachedReadyCheck {
    direction_tag: u8,
    key: (u64, u64),
    provider: ProviderIdentity,
    result: std::result::Result<(), String>,
}

/// Non-semantic derived caches owned by [`UndoStack`], cleared on any mutation.
#[derive(Debug, Clone, Default)]
struct StackCaches {
    preserved_index: Option<Arc<PreservedTargetIndex>>,
    ready_check: Option<CachedReadyCheck>,
}

impl PartialEq for StackCaches {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for StackCaches {}

/// Borrowed view of the top of an [`UndoStack`] — avoids cloning large
/// [`UndoReceipt`]s on read-only status checks.
pub(crate) enum TopRef<'a> {
    Empty,
    Spent,
    Consuming,
    Ready(&'a UndoReceipt),
    Unavailable(&'a UndoUnavailable),
}

/// Undo entries ordered by source submission sequence; the top is the last.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UndoStack {
    entries: Vec<StackEntry>,
    /// Receipt most recently consumed by an undo, reported when nothing is left.
    spent: Option<UndoReceipt>,
    /// No entry at or below this sequence may enter the stack again.
    retired: Option<u64>,
    /// Derived lookup caches; invalidated on every stack mutation.
    caches: StackCaches,
}

impl UndoStack {
    fn invalidate_caches(&mut self) {
        self.caches.preserved_index = None;
        self.caches.ready_check = None;
    }

    /// Entries from the bottom (oldest) to the top (newest).
    pub(crate) fn entries(&self) -> &[StackEntry] {
        &self.entries
    }

    /// Borrowed view of the top entry without cloning any [`UndoReceipt`].
    pub(crate) fn top_ref(&self) -> TopRef<'_> {
        match (self.entries.last(), &self.spent) {
            (Some(entry), _) => match &entry.state {
                RecoveredUndo::Empty => TopRef::Empty,
                RecoveredUndo::Spent(_) => TopRef::Spent,
                RecoveredUndo::Consuming { .. } => TopRef::Consuming,
                RecoveredUndo::Ready(receipt) => TopRef::Ready(receipt),
                RecoveredUndo::Unavailable(descriptor) => TopRef::Unavailable(descriptor),
            },
            (None, Some(_)) => TopRef::Spent,
            (None, None) => TopRef::Empty,
        }
    }

    /// Look up a cached readiness verdict for `(direction_tag, key, provider)`.
    pub(crate) fn cached_ready_check(
        &self,
        direction_tag: u8,
        key: (u64, u64),
        provider: &ProviderIdentity,
    ) -> Option<&std::result::Result<(), String>> {
        self.caches
            .ready_check
            .as_ref()
            .filter(|cached| {
                cached.direction_tag == direction_tag
                    && cached.key == key
                    && cached.provider == *provider
            })
            .map(|cached| &cached.result)
    }

    /// Cache the readiness verdict for the current top receipt.
    pub(crate) fn set_cached_ready_check(
        &mut self,
        direction_tag: u8,
        key: (u64, u64),
        provider: ProviderIdentity,
        result: std::result::Result<(), String>,
    ) {
        self.caches.ready_check = Some(CachedReadyCheck {
            direction_tag,
            key,
            provider,
            result,
        });
    }

    /// Return all unique `(EffectPath, MutationProof)` pairs from ready or
    /// consuming receipts whose path is covered by any root in `touched_paths`.
    ///
    /// Lazily builds a path-sorted index once per stack mutation so a batch of
    /// `K` touched paths against `E` undo effects runs in `O(K log E + matches)`
    /// instead of `O(K * E)`.
    pub(crate) fn preserved_targets_for_paths(
        &mut self,
        touched_paths: &[VPath],
    ) -> Vec<(EffectPath, MutationProof)> {
        if touched_paths.is_empty() {
            return Vec::new();
        }
        let index = self
            .caches
            .preserved_index
            .get_or_insert_with(|| {
                let mut seen: HashSet<(EffectPath, MutationProof)> = HashSet::new();
                let mut entries: Vec<(EffectPath, MutationProof)> = Vec::new();
                for entry in &self.entries {
                    let Some(receipt) = entry.receipt() else {
                        continue;
                    };
                    for effect in receipt.effects() {
                        let (target, proof) = match effect {
                            UndoEffect::Created { target, proof }
                            | UndoEffect::Replaced { target, proof, .. }
                            | UndoEffect::MovedCrossVolume {
                                to: target, proof, ..
                            } => (target, *proof),
                            _ => continue,
                        };
                        let pair = (target.clone(), proof);
                        if seen.insert(pair.clone()) {
                            entries.push(pair);
                        }
                    }
                }
                entries.sort_unstable_by(|a, b| a.0.path().segments().cmp(b.0.path().segments()));
                Arc::new(PreservedTargetIndex { entries })
            })
            .clone();

        if index.entries.is_empty() {
            return Vec::new();
        }

        let mut candidates: Vec<(EffectPath, MutationProof)> = Vec::new();
        let mut seen: HashSet<(EffectPath, MutationProof)> = HashSet::new();
        for root in touched_paths {
            let root_segs = root.segments();
            let start = index
                .entries
                .partition_point(|(target, _)| target.path().segments() < root_segs);
            for (target, proof) in &index.entries[start..] {
                let cand_segs = target.path().segments();
                if cand_segs.len() < root_segs.len() || cand_segs[..root_segs.len()] != *root_segs {
                    break;
                }
                let pair = (target.clone(), *proof);
                if seen.insert(pair.clone()) {
                    candidates.push(pair);
                }
            }
        }
        candidates
    }

    /// The top entry, or what the last undo spent when the stack is empty.
    pub(crate) fn top(&self) -> RecoveredUndo {
        match (self.entries.last(), &self.spent) {
            (Some(entry), _) => entry.state.clone(),
            (None, Some(spent)) => RecoveredUndo::Spent(spent.clone()),
            (None, None) => RecoveredUndo::Empty,
        }
    }

    pub(crate) fn spent(&self) -> Option<&UndoReceipt> {
        self.spent.as_ref()
    }

    pub(crate) fn retired(&self) -> Option<u64> {
        self.retired
    }

    /// Whether `sequence` is on the stack or can never be pushed again.
    pub(crate) fn knows(&self, sequence: u64) -> bool {
        self.retired.is_some_and(|retired| sequence <= retired)
            || self
                .entries
                .iter()
                .any(|entry| entry.sequence() == sequence)
    }

    /// Insert beneath every later submission; replaces an entry of the same sequence.
    pub(crate) fn insert(&mut self, entry: StackEntry) {
        self.invalidate_caches();
        let sequence = entry.sequence();
        self.entries
            .retain(|current| current.sequence() != sequence);
        let at = self
            .entries
            .partition_point(|current| current.sequence() < sequence);
        self.entries.insert(at, entry);
    }

    /// Drop every entry for good; none of them can be pushed again.
    pub(crate) fn clear(&mut self) {
        self.invalidate_caches();
        if let Some(newest) = self.entries.last().map(StackEntry::sequence) {
            self.retire(newest);
        }
        self.entries.clear();
        self.spent = None;
    }

    /// Legacy single-slot replacement: forget everything, then hold `entry`.
    pub(crate) fn replace_with(&mut self, entry: Option<StackEntry>) {
        self.invalidate_caches();
        self.entries.clear();
        self.spent = None;
        self.entries.extend(entry);
    }

    /// Mark the exact ready entry as being consumed by `reverse_job`.
    pub(crate) fn mark_consuming(
        &mut self,
        source: u64,
        sequence: u64,
        reverse_job: JobId,
    ) -> bool {
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.key() == (source, sequence))
        else {
            return false;
        };
        let RecoveredUndo::Ready(receipt) = &entry.state else {
            return false;
        };
        entry.state = RecoveredUndo::Consuming {
            receipt: receipt.clone(),
            reverse_job,
        };
        self.invalidate_caches();
        true
    }

    /// The entry currently being consumed, if any.
    pub(crate) fn consuming(&self) -> Option<(UndoReceipt, JobId)> {
        self.entries.iter().find_map(|entry| match &entry.state {
            RecoveredUndo::Consuming {
                receipt,
                reverse_job,
            } => Some((receipt.clone(), *reverse_job)),
            _ => None,
        })
    }

    /// Durably consumed: remove the exact ready or consuming entry.
    pub(crate) fn spend(&mut self, source: u64, sequence: u64) -> bool {
        self.retire(sequence);
        let Some(at) = self.position(source, sequence) else {
            return false;
        };
        let Some(receipt) = self.entries.get(at).and_then(StackEntry::receipt).cloned() else {
            return false;
        };
        self.entries.remove(at);
        self.spent = Some(receipt);
        self.invalidate_caches();
        true
    }

    /// Remove the exact entry for good, whatever its state.
    pub(crate) fn evict(&mut self, source: u64, sequence: u64) -> Option<StackEntry> {
        self.retire(sequence);
        let removed = self
            .position(source, sequence)
            .map(|at| self.entries.remove(at));
        if removed.is_some() {
            self.invalidate_caches();
        }
        removed
    }

    /// Raise the frontier below which nothing can be pushed again.
    pub(crate) fn retire(&mut self, sequence: u64) {
        self.retired = Some(
            self.retired
                .map_or(sequence, |current| current.max(sequence)),
        );
    }

    /// Bottom entries that must go so the rest fit `limits`, oldest first.
    /// An entry being consumed is never chosen.
    pub(crate) fn over_limits(&self, limits: UndoLimits) -> Vec<(u64, u64)> {
        let mut count = self.entries.len();
        let mut bytes: u64 = self.entries.iter().map(StackEntry::backup_bytes).sum();
        let mut evicted = Vec::new();
        for entry in &self.entries {
            if count <= limits.max_steps().get() && bytes <= limits.max_backup_bytes() {
                break;
            }
            if matches!(entry.state, RecoveredUndo::Consuming { .. }) {
                break;
            }
            count -= 1;
            bytes = bytes.saturating_sub(entry.backup_bytes);
            evicted.push(entry.key());
        }
        evicted
    }

    fn position(&self, source: u64, sequence: u64) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.key() == (source, sequence))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::undo::UndoOrigin;

    fn effect_path(p: &str) -> EffectPath {
        EffectPath::new(
            ProviderIdentity::new("local:test"),
            VPath::parse(p).expect("vpath"),
        )
    }

    fn proof(byte: u8) -> MutationProof {
        MutationProof::new(1, [byte; 16])
    }

    #[test]
    fn preserved_targets_index_finds_exact_and_subtree_matches_and_invalidates() {
        let mut stack = UndoStack::default();
        let mut effects = Vec::new();
        for i in 0..500u32 {
            effects.push(UndoEffect::Created {
                target: effect_path(&format!("/dir_a/file_{i:04}.txt")),
                proof: proof((i % 251) as u8),
            });
        }
        effects.push(UndoEffect::Created {
            target: effect_path("/dir_b/nested/deep.txt"),
            proof: proof(9),
        });
        // Duplicate effect across receipts to verify deduplication.
        let receipt1 = UndoReceipt::new(JobId::new(1), UndoOrigin::Copy, 1, effects);
        let receipt2 = UndoReceipt::new(
            JobId::new(2),
            UndoOrigin::Copy,
            2,
            vec![UndoEffect::Created {
                target: effect_path("/dir_b/nested/deep.txt"),
                proof: proof(9),
            }],
        );
        stack.insert(StackEntry::ready(receipt1, 0));
        stack.insert(StackEntry::ready(receipt2, 0));

        // Disjoint path returns nothing.
        let none = stack.preserved_targets_for_paths(&[VPath::parse("/dir_c").expect("vpath")]);
        assert!(none.is_empty());

        // Subtree root matches nested file once (deduplicated).
        let subtree = stack.preserved_targets_for_paths(&[VPath::parse("/dir_b").expect("vpath")]);
        assert_eq!(subtree.len(), 1);
        assert_eq!(subtree[0].0, effect_path("/dir_b/nested/deep.txt"));

        // Exact file + parent overlap deduplicates cleanly.
        let exact = stack.preserved_targets_for_paths(&[
            VPath::parse("/dir_a/file_0042.txt").expect("vpath"),
            VPath::parse("/dir_a/file_0042.txt").expect("vpath"),
        ]);
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].0, effect_path("/dir_a/file_0042.txt"));

        // Cache invalidates after eviction.
        stack.evict(1, 1);
        let after_evict =
            stack.preserved_targets_for_paths(&[VPath::parse("/dir_a").expect("vpath")]);
        assert!(after_evict.is_empty());
    }

    #[test]
    fn cached_ready_check_invalidates_on_stack_mutation() {
        let mut stack = UndoStack::default();
        let receipt = UndoReceipt::new(
            JobId::new(1),
            UndoOrigin::Copy,
            1,
            vec![UndoEffect::Created {
                target: effect_path("/a.txt"),
                proof: proof(1),
            }],
        );
        stack.insert(StackEntry::ready(receipt, 0));
        let pid = ProviderIdentity::new("local:test");
        assert!(stack.cached_ready_check(0, (1, 1), &pid).is_none());
        stack.set_cached_ready_check(0, (1, 1), pid.clone(), Ok(()));
        assert_eq!(stack.cached_ready_check(0, (1, 1), &pid), Some(&Ok(())));

        assert!(stack.mark_consuming(1, 1, JobId::new(2)));
        assert!(stack.cached_ready_check(0, (1, 1), &pid).is_none());
    }
}
