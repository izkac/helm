//! Planning and execution for one receipt's inverse effects.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use quickthorn_platform::trash::{Trash, TrashReceipt, TrashRestoreError};
use quickthorn_vfs::{
    CopyBatchItem, CopyBatchOptions, DeleteMode, FileType, GuardedBackupRestoreOutcome,
    GuardedDeleteOutcome, GuardedRelocationOutcome, Metadata, MutationProof, SetAttributesRequest,
    StagingTag, UndoBackupTag, VPath, VfsError, VfsName, VfsProvider, WriteOptions,
};
use serde::{Deserialize, Serialize};

use crate::{
    BackupOwnership, EffectPath, ProviderIdentity, RelocationIdentity, UndoEffect, UndoReceipt,
};

/// One ordinary item in a reverse plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReversePlanItem {
    /// Remove one entry created by the source job, guarded by its exact proof.
    RemoveLink {
        target: EffectPath,
        guard: quickthorn_vfs::LinkGuard,
    },
    RemoveCreated {
        target: EffectPath,
        proof: MutationProof,
        tag: UndoBackupTag,
    },
    /// Move the exact recorded entry from its current path back to its original path.
    Relocate {
        source: EffectPath,
        destination: EffectPath,
        identity: RelocationIdentity,
        guard_tag: UndoBackupTag,
    },
    /// Replace the still-matching published result with its exact prior backup.
    RestoreReplaced {
        target: EffectPath,
        backup: BackupOwnership,
        proof: MutationProof,
        rollback_tag: UndoBackupTag,
        /// An earlier reverse item moves this exact result away, leaving the
        /// target vacant for its prior backup.
        result_relocated_first: bool,
    },
    /// Restore the exact platform trash item to its recorded original path.
    RestoreTrashed {
        original: EffectPath,
        receipt: TrashReceipt,
    },
    /// Redo of a mkdir: create the directory an undo removed. Refuses an
    /// occupied path rather than adopting whatever is there.
    CreateDirectory { target: EffectPath },
    /// Reverse a cross-volume file move: copy `to` back to vacant `from`, then
    /// guarded-remove `to` (or restore its overwrite backup).
    RestoreCrossVolumeMove {
        from: EffectPath,
        to: EffectPath,
        proof: MutationProof,
        tag: UndoBackupTag,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backup: Option<BackupOwnership>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rollback_tag: Option<UndoBackupTag>,
    },
}

/// Items to execute in their listed order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReversePlan {
    items: Vec<ReversePlanItem>,
}

impl ReversePlan {
    pub(crate) fn from_items(items: Vec<ReversePlanItem>) -> Self {
        Self { items }
    }

    pub fn items(&self) -> &[ReversePlanItem] {
        &self.items
    }

    /// NTFS serialises much of the work in a single folder. Put the first
    /// file of each folder first, then the second, and so on, so that what runs
    /// side by side is in different ones. Only a new
    /// submission gets this order. A resumed job uses its journal verbatim.
    pub(crate) fn spread_moves(mut self) -> Self {
        let start = self
            .items
            .iter()
            .take_while(|item| matches!(item, ReversePlanItem::CreateDirectory { .. }))
            .count();
        // Steps of files that have nothing to do with each other, up to the first
        // one that has. A pair stays together.
        let mut taken: HashSet<&[VfsName]> = HashSet::new();
        let mut above: HashSet<&[VfsName]> = HashSet::new();
        let mut per_folder: HashMap<&[VfsName], usize> = HashMap::new();
        let mut order = Vec::new();
        let mut end = start;
        'steps: for step in self.items[start..].chunk_by(completes) {
            let (place, other) = match &step[0] {
                ReversePlanItem::RestoreCrossVolumeMove {
                    from,
                    to,
                    backup: None,
                    ..
                } => (from, Some(to)),
                ReversePlanItem::Relocate {
                    source,
                    destination,
                    ..
                } => (source, Some(destination)),
                ReversePlanItem::RemoveCreated { target, .. }
                | ReversePlanItem::RestoreReplaced { target, .. } => (target, None),
                _ => break,
            };
            for path in std::iter::once(place).chain(other) {
                let path = path.path().segments();
                let parents = || (1..path.len()).map(|len| &path[..len]);
                if above.contains(path) || parents().any(|dir| taken.contains(dir)) {
                    break 'steps;
                }
                if !taken.insert(path) {
                    break 'steps;
                }
                above.extend(parents());
            }
            let Some((_, folder)) = place.path().segments().split_last() else {
                break;
            };
            let rank = per_folder.entry(folder).or_insert(0);
            order.push((*rank, end..end + step.len()));
            *rank += 1;
            end += step.len();
        }
        if end - start < WORTH_SPREADING || per_folder.len() < 2 {
            return self;
        }
        order.sort_by_key(|(rank, _)| *rank);
        let mut items: Vec<_> = self.items.drain(..).map(Some).collect();
        let order = (0..start)
            .chain(order.into_iter().flat_map(|(_, step)| step))
            .chain(end..items.len());
        self.items = order.filter_map(|at| items[at].take()).collect();
        self
    }
}

/// A receipt cannot yet be represented by the implemented reverse item set.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReversePlanError {
    #[error("undo effect {effect_index} is not supported by this reverse planner")]
    UnsupportedEffect { effect_index: usize },
    #[error("could not create the guarded-delete tag for effect {effect_index}: {message}")]
    InvalidGuardTag {
        effect_index: usize,
        message: String,
    },
}

/// Whether a missing entry has a durable completed-item checkpoint behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReverseExecutionMode {
    /// A new reverse attempt. Missing output is stale state, not success.
    Fresh,
    /// Recovery proved this exact inverse item completed before the restart.
    RecoveredCheckpointed,
    /// This inverse item may have completed just before the restart, too late
    /// for its checkpoint to survive a power cut ([`REVERSE_SYNC_EVERY`]). It
    /// runs like a new one, except that an entry which is already where the
    /// item would have put it counts as done.
    RecoveredUncertain,
}

/// Most finished inverse items whose checkpoints one durable journal write
/// covers, and so the most a power cut can make a resumed undo look at again,
/// apart from the second half of a pair that starts at the end ([`window`]).
/// A killed process loses none: the records are written, only not flushed.
pub(crate) const REVERSE_SYNC_EVERY: usize = 256;

/// Below this many steps, arranging them for several workers takes longer than
/// it saves.
const WORTH_SPREADING: usize = 64;

impl ReversePlanItem {
    /// Whether [`ReverseExecutionMode::RecoveredUncertain`] can tell that this
    /// item already ran, so that its checkpoint may wait for the next flush.
    pub(crate) fn recognisable_when_done(&self) -> bool {
        matches!(
            self,
            Self::RemoveCreated { .. }
                | Self::Relocate { .. }
                | Self::RestoreTrashed { .. }
                | Self::RestoreCrossVolumeMove { backup: None, .. }
                | Self::RestoreReplaced { .. }
        )
    }
}

pub(crate) fn separate_move_folders(items: &[(ReversePlanItem, bool)], width: usize) -> bool {
    let mut folders = std::collections::HashSet::new();
    for (item, _) in items.iter().take(width) {
        let ReversePlanItem::RestoreCrossVolumeMove {
            from, backup: None, ..
        } = item
        else {
            return false;
        };
        let Some((_, parent)) = from.path().segments().split_last() else {
            return false;
        };
        folders.insert(parent);
    }
    folders.len() == width
}

/// Whether `item` puts back the file that the one moved away by `before` had
/// replaced. The two run one after the other, but beside other such pairs.
pub(crate) fn completes(before: &ReversePlanItem, item: &ReversePlanItem) -> bool {
    matches!(
        (before, item),
        (
            ReversePlanItem::Relocate { source, .. },
            ReversePlanItem::RestoreReplaced { target, result_relocated_first: true, .. },
        ) if source == target
    )
}

/// How many of the leading `items` to run next: those that are [`independent`],
/// without half a pair at the end. One pair is taken whole, even beyond `most`: a
/// stop between its halves would leave a name empty.
pub(crate) fn window(items: &[ReversePlanItem], most: usize) -> usize {
    match independent(items, most) {
        cut if cut >= items.len() || !completes(&items[cut - 1], &items[cut]) => cut,
        1 => 2,
        cut => cut - 1,
    }
}

/// How many of the leading `items`, `most` at the most, can run side by side:
/// files to remove, to move back, to put back in place of the one that replaced
/// them, or to bring back from another drive, whose paths have nothing to do with
/// each other, apart from pairs ([`completes`]). At least 1.
pub(crate) fn independent(items: &[ReversePlanItem], most: usize) -> usize {
    // The paths already accepted are sorted and prefix-free. An ancestor
    // or descendant compares equal over the shorter path. All such matches
    // are contiguous, so one binary search finds any dependency.
    let mut taken: Vec<&[VfsName]> = Vec::with_capacity(2 * most.min(items.len()));
    for (count, item) in items.iter().take(most).enumerate() {
        if count > 0 && completes(&items[count - 1], item) {
            continue;
        }
        let (first, second) = match item {
            ReversePlanItem::RemoveCreated { target, .. }
            | ReversePlanItem::RestoreReplaced { target, .. } => (target, None),
            ReversePlanItem::Relocate {
                source,
                destination,
                ..
            } => (source, Some(destination)),
            ReversePlanItem::RestoreCrossVolumeMove {
                from,
                to,
                backup: None,
                ..
            } => (from, Some(to)),
            _ => return count.max(1),
        };
        for path in std::iter::once(first).chain(second) {
            let path = path.path().segments();
            match taken.binary_search_by(|other| {
                let common = other.len().min(path.len());
                other[..common].cmp(&path[..common])
            }) {
                Ok(_) => return count.max(1),
                Err(pos) => taken.insert(pos, path),
            }
        }
    }
    items.len().min(most).max(1)
}

/// A safe refusal that left the named public state untouched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReverseRefusal {
    ProviderIdentityMismatch,
    Stale,
    Missing,
    DirectoryNotEmpty,
    DestinationOccupied,
    BackupMissing,
    Unsupported,
}

/// Observable result of executing one reverse item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReverseItemOutcome {
    Removed,
    Relocated,
    ReplacementRestored,
    TrashRestored,
    DirectoryCreated,
    /// Accepted only for a durable recovered checkpoint.
    AlreadyRemoved,
    AlreadyRelocated,
    AlreadyRestored,
    AlreadyTrashRestored,
    Refused(ReverseRefusal),
    Failed(VfsError),
    TrashFailed(TrashRestoreError),
}

/// Whole-plan preflight failure before any inverse item has run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReversePreflightError {
    #[error("reverse item {item_index} refused preflight: {reason:?}")]
    Refused {
        item_index: usize,
        reason: ReverseRefusal,
    },
    #[error("reverse item {item_index} preflight failed: {error}")]
    Failed { item_index: usize, error: VfsError },
    #[error("reverse item {item_index} trash preflight failed: {error}")]
    TrashFailed {
        item_index: usize,
        error: TrashRestoreError,
    },
}

/// Plan Created effects in receipt reverse order.
///
/// The guard tag is derived only from durable receipt fields and the recorded
/// effect index. The resulting exact tag travels with the plan item and is
/// passed unchanged to the provider's atomic guarded delete.
pub fn plan_created_reversal(receipt: &UndoReceipt) -> Result<ReversePlan, ReversePlanError> {
    let mut items = Vec::with_capacity(receipt.effects().len());
    for (effect_index, effect) in receipt.effects().iter().enumerate().rev() {
        let UndoEffect::Created { target, proof } = effect else {
            return Err(ReversePlanError::UnsupportedEffect { effect_index });
        };
        let tag_text = format!(
            "uc-{:x}-{:x}-{effect_index:x}",
            receipt.source_job_id().get(),
            receipt.submission_sequence()
        );
        let tag =
            UndoBackupTag::new(tag_text).map_err(|error| ReversePlanError::InvalidGuardTag {
                effect_index,
                message: error.to_string(),
            })?;
        items.push(ReversePlanItem::RemoveCreated {
            target: target.clone(),
            proof: *proof,
            tag,
        });
    }
    Ok(ReversePlan { items })
}

pub(crate) fn reverse_tag(
    prefix: &str,
    receipt: &UndoReceipt,
    effect_index: usize,
) -> Result<UndoBackupTag, ReversePlanError> {
    UndoBackupTag::new(format!(
        "{prefix}-{:x}-{:x}-{effect_index:x}",
        receipt.source_job_id().get(),
        receipt.submission_sequence()
    ))
    .map_err(|error| ReversePlanError::InvalidGuardTag {
        effect_index,
        message: error.to_string(),
    })
}

/// Plan every currently supported effect in receipt reverse order.
pub fn plan_reversal(receipt: &UndoReceipt) -> Result<ReversePlan, ReversePlanError> {
    let mut items = Vec::with_capacity(receipt.effects().len());
    let mut relocated = std::collections::HashSet::new();
    // Cross-volume moved directories appear leaf-first in completion order, so
    // iterating in reverse creates source parents before children, before any
    // moved files are copied back into them.
    for effect in receipt.effects().iter().rev() {
        if let UndoEffect::MovedCrossVolumeDir { from, .. } = effect {
            items.push(ReversePlanItem::CreateDirectory {
                target: from.clone(),
            });
        }
    }
    for (effect_index, effect) in receipt.effects().iter().enumerate().rev() {
        match effect {
            UndoEffect::LinkCreated { target, guard } => items.push(ReversePlanItem::RemoveLink {
                target: target.clone(),
                guard: guard.clone(),
            }),
            UndoEffect::Created { target, proof } => {
                let tag = reverse_tag("uc", receipt, effect_index)?;
                items.push(ReversePlanItem::RemoveCreated {
                    target: target.clone(),
                    proof: *proof,
                    tag,
                });
            }
            UndoEffect::Relocated { from, to, identity } => {
                relocated.insert(to);
                items.push(ReversePlanItem::Relocate {
                    source: to.clone(),
                    destination: from.clone(),
                    identity: identity.clone(),
                    guard_tag: reverse_tag("uq", receipt, effect_index)?,
                });
            }
            UndoEffect::Replaced {
                target,
                backup,
                proof,
            } => {
                let result_relocated_first = relocated.contains(target);
                items.push(ReversePlanItem::RestoreReplaced {
                    target: target.clone(),
                    backup: backup.clone(),
                    proof: *proof,
                    rollback_tag: reverse_tag("ur", receipt, effect_index)?,
                    result_relocated_first,
                });
            }
            UndoEffect::Trashed { original, receipt } => {
                items.push(ReversePlanItem::RestoreTrashed {
                    original: original.clone(),
                    receipt: receipt.clone(),
                });
            }
            UndoEffect::MovedCrossVolume {
                from,
                to,
                proof,
                backup,
            } => {
                let tag = reverse_tag("ux", receipt, effect_index)?;
                let rollback_tag = backup
                    .as_ref()
                    .map(|_| reverse_tag("uxr", receipt, effect_index))
                    .transpose()?;
                items.push(ReversePlanItem::RestoreCrossVolumeMove {
                    from: from.clone(),
                    to: to.clone(),
                    proof: *proof,
                    tag,
                    backup: backup.clone(),
                    rollback_tag,
                });
            }
            UndoEffect::MovedCrossVolumeDir { .. } => {}
        }
    }
    // Remove newly created cross-volume destination directories leaf-first
    // (forward completion order) after their files have moved back.
    for (effect_index, effect) in receipt.effects().iter().enumerate() {
        if let UndoEffect::MovedCrossVolumeDir {
            to,
            created_proof: Some(proof),
            ..
        } = effect
        {
            let tag = reverse_tag("uxd", receipt, effect_index)?;
            items.push(ReversePlanItem::RemoveCreated {
                target: to.clone(),
                proof: *proof,
                tag,
            });
        }
    }
    Ok(ReversePlan { items })
}

/// Check every current source and original destination before any relocation runs.
///
/// The small virtual namespace applies earlier planned relocations in memory,
/// which lets rename chains and temporary-name swaps preflight as a whole.
pub fn preflight_reverse_plan(
    plan: &ReversePlan,
    provider_identity: &ProviderIdentity,
    provider: &(dyn VfsProvider + Sync),
) -> Result<(), ReversePreflightError> {
    crate::redo::preflight_created_directories(plan, provider_identity, provider)?;
    preflight_reverse_plan_impl(plan, provider_identity, provider, None)
}

/// Preflight a reverse plan that may contain exact trash receipts.
pub fn preflight_reverse_plan_with_trash(
    plan: &ReversePlan,
    provider_identity: &ProviderIdentity,
    provider: &(dyn VfsProvider + Sync),
    trash: &dyn Trash,
) -> Result<(), ReversePreflightError> {
    crate::redo::preflight_created_directories(plan, provider_identity, provider)?;
    preflight_reverse_plan_impl(plan, provider_identity, provider, Some(trash))
}

/// Reading proofs on one drive scales further than probing a second
/// drive for vacant names. Receipt checks also share one bin directory.
fn preflight_readers(plan: &ReversePlan, provider: &dyn VfsProvider) -> crate::pace::Pace {
    use crate::pace::Pace;

    let available = provider.parallel_items();
    if !cfg!(windows) {
        return Pace::fixed(available.min(3));
    }
    let most = available
        .min(std::thread::available_parallelism().map_or(1, usize::from))
        .min(6);
    let Some((name, usual, source, dest)) = plan.items().iter().find_map(|item| match item {
        ReversePlanItem::RestoreCrossVolumeMove { from, to, .. } => {
            Some(("check-move", 4, to, from))
        }
        ReversePlanItem::RemoveCreated { target, .. } => Some(("check-copy", 6, target, target)),
        ReversePlanItem::RestoreTrashed { original, .. } => {
            Some(("check-trash", 4, original, original))
        }
        ReversePlanItem::RestoreReplaced { target, .. } => {
            Some(("check-replaced", 6, target, target))
        }
        ReversePlanItem::Relocate {
            source,
            destination,
            ..
        } => Some(("check-moved", 6, source, destination)),
        _ => None,
    }) else {
        return Pace::fixed(most);
    };
    if plan.items().len() < WORTH_SPREADING || most <= 1 {
        return Pace::fixed(usual.min(most));
    }
    let scope = |path: &EffectPath| provider.transfer_scope(path.path());
    Pace::start((name, scope(source), scope(dest)), usual, most)
}

/// Every folder that holds, at any depth, something the plan removes, with the
/// first such item.
fn folders_with_earlier_items(plan: &ReversePlan) -> HashMap<&[VfsName], usize> {
    let mut folders = HashMap::new();
    for (item_index, item) in plan.items().iter().enumerate() {
        let (ReversePlanItem::RemoveCreated { target: child, .. }
        | ReversePlanItem::RestoreCrossVolumeMove { to: child, .. }) = item
        else {
            continue;
        };
        let mut rest = child.path().segments();
        while let Some((_, folder)) = rest.split_last() {
            // Its own parents went in with it.
            if folders.contains_key(folder) {
                break;
            }
            folders.insert(folder, item_index);
            rest = folder;
        }
    }
    folders
}

/// What the drive says about a [`ReversePlanItem::Relocate`] before any item runs.
struct RelocationFacts {
    supported: bool,
    identity: Result<String, VfsError>,
    destination: Result<(), VfsError>,
}

impl RelocationFacts {
    fn look(
        item: &ReversePlanItem,
        recreated: &HashSet<&VPath>,
        provider: &dyn VfsProvider,
        supported: &Mutex<HashSet<(VPath, VPath, String)>>,
    ) -> Option<Self> {
        let ReversePlanItem::Relocate {
            source,
            destination,
            identity,
            ..
        } = item
        else {
            return None;
        };
        // Ask about the nearest folder that is there already: the plan makes the
        // others first.
        let mut place = destination.path().clone();
        let mut parent = crate::redo::parent(&place);
        while recreated.contains(&parent) {
            place = parent;
            parent = crate::redo::parent(&place);
        }
        // The answer depends on the two folders and on the kind of entry, and
        // checking each folder on the way to them is slow.
        let kind = identity.as_str().split(':').next().unwrap_or_default();
        let folders = (
            crate::redo::parent(source.path()),
            crate::redo::parent(&place),
            kind.to_owned(),
        );
        let lock = || supported.lock().unwrap_or_else(PoisonError::into_inner);
        let known = lock().contains(&folders);
        let is_supported = known || provider.supports_guarded_relocation(source.path(), &place);
        if is_supported && !known {
            lock().insert(folders);
        }
        Some(Self {
            supported: is_supported,
            identity: provider.inspect_relocation_identity(source.path(), identity.as_str()),
            destination: provider.metadata(destination.path()).map(drop),
        })
    }
}

/// The checks of one item that nothing else in the plan can change.
fn preflight_alone(
    item_index: usize,
    item: &ReversePlanItem,
    folders: &HashMap<&[VfsName], usize>,
    provider_identity: &ProviderIdentity,
    provider: &(dyn VfsProvider + Sync),
    trash: Option<&dyn Trash>,
) -> Result<(), ReversePreflightError> {
    match item {
        ReversePlanItem::RemoveCreated { target, proof, .. } => {
            if target.provider() != provider_identity {
                return Err(ReversePreflightError::Refused {
                    item_index,
                    reason: ReverseRefusal::ProviderIdentityMismatch,
                });
            }
            match provider.mutation_proof_matches(target.path(), proof) {
                Ok(true) => {}
                Ok(false)
                    if folders
                        .get(target.path().segments())
                        .is_some_and(|&earlier| earlier < item_index) =>
                {
                    // A created directory's proof was captured before its
                    // known children were added. Its authoritative proof
                    // check is therefore deferred until those earlier
                    // leaf-first items have been removed.
                }
                Ok(false) => {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::Stale,
                    });
                }
                Err(VfsError::NotFound { .. }) => {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::Missing,
                    });
                }
                Err(error) => {
                    return Err(ReversePreflightError::Failed { item_index, error });
                }
            }
        }
        ReversePlanItem::RestoreReplaced {
            target,
            backup,
            proof,
            result_relocated_first,
            ..
        } => {
            if target.provider() != provider_identity || backup.destination() != target {
                return Err(ReversePreflightError::Refused {
                    item_index,
                    reason: ReverseRefusal::ProviderIdentityMismatch,
                });
            }
            if !result_relocated_first {
                match provider.mutation_proof_matches(target.path(), proof) {
                    Ok(true) => {}
                    Ok(false) | Err(VfsError::NotFound { .. }) => {
                        return Err(ReversePreflightError::Refused {
                            item_index,
                            reason: ReverseRefusal::Stale,
                        });
                    }
                    Err(error) => {
                        return Err(ReversePreflightError::Failed { item_index, error });
                    }
                }
            }
            match provider.undo_backup_exists(target.path(), backup.tag()) {
                Ok(true) => {}
                Ok(false) | Err(VfsError::NotFound { .. }) => {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::BackupMissing,
                    });
                }
                Err(error) => {
                    return Err(ReversePreflightError::Failed { item_index, error });
                }
            }
        }
        ReversePlanItem::RestoreTrashed { original, receipt } => {
            if original.provider() != provider_identity {
                return Err(ReversePreflightError::Refused {
                    item_index,
                    reason: ReverseRefusal::ProviderIdentityMismatch,
                });
            }
            let os_path = match provider.to_os_path(original.path()) {
                Ok(path) => path,
                Err(VfsError::Unsupported { .. }) => {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::Unsupported,
                    });
                }
                Err(error) => {
                    return Err(ReversePreflightError::Failed { item_index, error });
                }
            };
            if os_path != receipt.original_path() {
                return Err(ReversePreflightError::Refused {
                    item_index,
                    reason: ReverseRefusal::Stale,
                });
            }
            match provider.metadata(original.path()) {
                Ok(_) => {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::DestinationOccupied,
                    });
                }
                Err(VfsError::NotFound { .. }) => {}
                Err(error) => {
                    return Err(ReversePreflightError::Failed { item_index, error });
                }
            }
            let Some(trash) = trash else {
                return Err(ReversePreflightError::Refused {
                    item_index,
                    reason: ReverseRefusal::Unsupported,
                });
            };
            if let Err(error) = trash.validate_restore(receipt) {
                if let Some(reason) = trash_refusal(&error) {
                    return Err(ReversePreflightError::Refused { item_index, reason });
                }
                return Err(ReversePreflightError::TrashFailed { item_index, error });
            }
        }
        ReversePlanItem::RestoreCrossVolumeMove {
            from,
            to,
            proof,
            backup,
            ..
        } => {
            if from.provider() != provider_identity
                || to.provider() != provider_identity
                || backup.as_ref().is_some_and(|b| b.destination() != to)
            {
                return Err(ReversePreflightError::Refused {
                    item_index,
                    reason: ReverseRefusal::ProviderIdentityMismatch,
                });
            }
            match provider.mutation_proof_matches(to.path(), proof) {
                Ok(true) => {}
                Ok(false) => {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::Stale,
                    });
                }
                Err(VfsError::NotFound { .. }) => {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::Missing,
                    });
                }
                Err(error) => {
                    return Err(ReversePreflightError::Failed { item_index, error });
                }
            }
            match provider.metadata_no_follow(from.path()) {
                Ok(_) => {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::DestinationOccupied,
                    });
                }
                Err(VfsError::NotFound { .. }) => {}
                Err(error) => {
                    return Err(ReversePreflightError::Failed { item_index, error });
                }
            }
            if let Some(backup) = backup {
                match provider.undo_backup_exists(to.path(), backup.tag()) {
                    Ok(true) => {}
                    Ok(false) | Err(VfsError::NotFound { .. }) => {
                        return Err(ReversePreflightError::Refused {
                            item_index,
                            reason: ReverseRefusal::BackupMissing,
                        });
                    }
                    Err(error) => {
                        return Err(ReversePreflightError::Failed { item_index, error });
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn preflight_reverse_plan_impl(
    plan: &ReversePlan,
    provider_identity: &ProviderIdentity,
    provider: &(dyn VfsProvider + Sync),
    trash: Option<&dyn Trash>,
) -> Result<(), ReversePreflightError> {
    // Reading every file is the slow part, and the checks of these kinds do not
    // depend on each other. They end at the first refusal, which is then the
    // first of its kind in the plan too.
    let folders = folders_with_earlier_items(plan);
    let readers = preflight_readers(plan, provider);
    let mut alone = crate::workers::run_side_by_side(
        readers.width,
        plan.items(),
        |item_index, item| {
            preflight_alone(
                item_index,
                item,
                &folders,
                provider_identity,
                provider,
                trash,
            )
        },
        Result::is_err,
        || false,
    )
    .into_iter();
    // What a move back finds now. Whether the plan itself changes that is settled
    // one by one below.
    let recreated: HashSet<&VPath> = plan
        .items()
        .iter()
        .filter_map(|item| match item {
            ReversePlanItem::CreateDirectory { target } => Some(target.path()),
            _ => None,
        })
        .collect();
    let supported = Mutex::default();
    let mut found = crate::workers::run_side_by_side(
        readers.width,
        plan.items(),
        |_, item| RelocationFacts::look(item, &recreated, provider, &supported),
        |_| false,
        || false,
    )
    .into_iter();
    if alone.len() == plan.items().len() && alone.as_slice().iter().all(Result::is_ok) {
        readers.did(alone.len() as u64);
        readers.finish();
    }
    let mut virtual_paths: HashMap<VPath, Option<RelocationIdentity>> = HashMap::new();
    for (item_index, item) in plan.items().iter().enumerate() {
        // Past the first refusal nothing is reached.
        alone.next().unwrap_or(Ok(()))?;
        let found = found.next().flatten();
        match item {
            ReversePlanItem::RemoveLink { target, .. } => {
                if target.provider() != provider_identity {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::ProviderIdentityMismatch,
                    });
                }
            }
            ReversePlanItem::CreateDirectory { .. } => {}
            ReversePlanItem::RemoveCreated { target, .. } => {
                virtual_paths.insert(target.path().clone(), None);
            }
            ReversePlanItem::Relocate {
                source,
                destination,
                identity,
                ..
            } => {
                if source.provider() != provider_identity
                    || destination.provider() != provider_identity
                    || source.provider() != destination.provider()
                {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::ProviderIdentityMismatch,
                    });
                }
                let Some(found) = found else {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::Unsupported,
                    });
                };
                if !found.supported {
                    return Err(ReversePreflightError::Failed {
                        item_index,
                        error: VfsError::Unsupported {
                            op: "relocate_if_identity_matches",
                        },
                    });
                }
                let actual_identity = match virtual_paths.get(source.path()) {
                    Some(Some(identity)) => identity.clone(),
                    Some(None) => {
                        return Err(ReversePreflightError::Refused {
                            item_index,
                            reason: ReverseRefusal::Missing,
                        });
                    }
                    None => match found.identity {
                        Ok(token) => RelocationIdentity::new(token).map_err(|error| {
                            ReversePreflightError::Failed {
                                item_index,
                                error: VfsError::InvalidInput {
                                    message: error.to_string(),
                                },
                            }
                        })?,
                        Err(VfsError::NotFound { .. }) => {
                            return Err(ReversePreflightError::Refused {
                                item_index,
                                reason: ReverseRefusal::Missing,
                            });
                        }
                        Err(error) => {
                            return Err(ReversePreflightError::Failed { item_index, error });
                        }
                    },
                };
                if &actual_identity != identity {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::Stale,
                    });
                }
                let destination_occupied = match virtual_paths.get(destination.path()) {
                    Some(value) => value.is_some(),
                    None => match found.destination {
                        Ok(()) => true,
                        Err(VfsError::NotFound { .. }) => false,
                        Err(error) => {
                            return Err(ReversePreflightError::Failed { item_index, error });
                        }
                    },
                };
                if destination_occupied {
                    return Err(ReversePreflightError::Refused {
                        item_index,
                        reason: ReverseRefusal::DestinationOccupied,
                    });
                }
                virtual_paths.insert(source.path().clone(), None);
                virtual_paths.insert(destination.path().clone(), Some(identity.clone()));
            }
            ReversePlanItem::RestoreReplaced { .. } => {}
            ReversePlanItem::RestoreTrashed { .. } => {}
            ReversePlanItem::RestoreCrossVolumeMove { to, .. } => {
                virtual_paths.insert(to.path().clone(), None);
            }
        }
    }
    Ok(())
}

/// Execute one Created inverse through the provider's atomic proof guard.
///
/// There is intentionally no separate proof check followed by `delete`: the
/// provider compares and quarantines the same entry at its mutation boundary.
pub fn execute_reverse_item(
    item: &ReversePlanItem,
    provider_identity: &ProviderIdentity,
    provider: &dyn VfsProvider,
    mode: ReverseExecutionMode,
) -> ReverseItemOutcome {
    execute_reverse_item_impl(
        item,
        provider_identity,
        provider,
        None,
        mode,
        &Default::default(),
    )
}

/// Execute one reverse item with the platform trash port available.
pub fn execute_reverse_item_with_trash(
    item: &ReversePlanItem,
    provider_identity: &ProviderIdentity,
    provider: &dyn VfsProvider,
    trash: &dyn Trash,
    mode: ReverseExecutionMode,
) -> ReverseItemOutcome {
    execute_reverse_item_impl(
        item,
        provider_identity,
        provider,
        Some(trash),
        mode,
        &Default::default(),
    )
}

pub(crate) fn execute_reverse_item_impl(
    item: &ReversePlanItem,
    provider_identity: &ProviderIdentity,
    provider: &dyn VfsProvider,
    trash: Option<&dyn Trash>,
    mode: ReverseExecutionMode,
    folders: &quickthorn_platform::file_batch::FolderBatch,
) -> ReverseItemOutcome {
    match item {
        ReversePlanItem::CreateDirectory { target } => {
            crate::redo::create_directory(target, provider_identity, provider)
        }
        ReversePlanItem::RemoveLink { target, guard } => {
            if target.provider() != provider_identity {
                return ReverseItemOutcome::Refused(ReverseRefusal::ProviderIdentityMismatch);
            }
            match provider.remove_link_guarded(target.path(), guard) {
                Ok(()) => ReverseItemOutcome::Removed,
                Err(VfsError::NotFound { .. })
                    if mode == ReverseExecutionMode::RecoveredCheckpointed =>
                {
                    ReverseItemOutcome::AlreadyRemoved
                }
                Err(e) => ReverseItemOutcome::Failed(e),
            }
        }
        ReversePlanItem::RemoveCreated { target, proof, tag } => {
            if target.provider() != provider_identity {
                return ReverseItemOutcome::Refused(ReverseRefusal::ProviderIdentityMismatch);
            }
            match provider.delete_if_proof_matches(target.path(), DeleteMode::Single, proof, tag) {
                Ok(GuardedDeleteOutcome::Deleted) => ReverseItemOutcome::Removed,
                Ok(GuardedDeleteOutcome::Stale) => {
                    ReverseItemOutcome::Refused(ReverseRefusal::Stale)
                }
                Err(VfsError::NotFound { .. }) if mode != ReverseExecutionMode::Fresh => {
                    ReverseItemOutcome::AlreadyRemoved
                }
                Err(VfsError::NotFound { .. }) => {
                    ReverseItemOutcome::Refused(ReverseRefusal::Missing)
                }
                Err(VfsError::DirectoryNotEmpty { .. }) => {
                    ReverseItemOutcome::Refused(ReverseRefusal::DirectoryNotEmpty)
                }
                Err(error) => ReverseItemOutcome::Failed(error),
            }
        }
        ReversePlanItem::Relocate {
            source,
            destination,
            identity,
            guard_tag,
        } => {
            if source.provider() != provider_identity
                || destination.provider() != provider_identity
                || source.provider() != destination.provider()
            {
                return ReverseItemOutcome::Refused(ReverseRefusal::ProviderIdentityMismatch);
            }
            match provider.relocate_if_identity_matches(
                source.path(),
                destination.path(),
                identity.as_str(),
                guard_tag,
            ) {
                Ok(GuardedRelocationOutcome::Relocated) => ReverseItemOutcome::Relocated,
                Err(VfsError::NotFound { .. })
                    if mode == ReverseExecutionMode::RecoveredCheckpointed =>
                {
                    ReverseItemOutcome::AlreadyRelocated
                }
                // Moved back before the interruption. The name it left is free,
                // or the file it had replaced is back there already.
                Ok(GuardedRelocationOutcome::Stale)
                | Err(VfsError::NotFound { .. } | VfsError::AlreadyExists { .. })
                    if mode == ReverseExecutionMode::RecoveredUncertain
                        && provider
                            .inspect_relocation_identity(destination.path(), identity.as_str())
                            .is_ok_and(|found| found == identity.as_str()) =>
                {
                    ReverseItemOutcome::AlreadyRelocated
                }
                Ok(GuardedRelocationOutcome::Stale) => {
                    ReverseItemOutcome::Refused(ReverseRefusal::Stale)
                }
                Err(VfsError::AlreadyExists { .. }) => {
                    ReverseItemOutcome::Refused(ReverseRefusal::DestinationOccupied)
                }
                Err(VfsError::NotFound { .. }) => {
                    ReverseItemOutcome::Refused(ReverseRefusal::Missing)
                }
                Err(error) => ReverseItemOutcome::Failed(error),
            }
        }
        ReversePlanItem::RestoreReplaced {
            target,
            backup,
            proof,
            rollback_tag,
            result_relocated_first,
        } => {
            if target.provider() != provider_identity || backup.destination() != target {
                return ReverseItemOutcome::Refused(ReverseRefusal::ProviderIdentityMismatch);
            }
            if *result_relocated_first {
                // This stand-in matches no entry, so it only asks whether the old
                // file is back already, without a search all over the drive.
                if mode != ReverseExecutionMode::Fresh
                    && provider.restore_backup_if_proof_matches(
                        target.path(),
                        backup.tag(),
                        &crate::runner::MOVED_OVER,
                        rollback_tag,
                    ) == Ok(GuardedBackupRestoreOutcome::BackupMissing)
                {
                    return ReverseItemOutcome::AlreadyRestored;
                }
                return match provider.restore_undo_backup(target.path(), backup.tag()) {
                    Ok(()) => ReverseItemOutcome::ReplacementRestored,
                    Err(VfsError::AlreadyExists { .. } | VfsError::NotFound { .. })
                        if mode != ReverseExecutionMode::Fresh
                            && provider.undo_backup_exists(target.path(), backup.tag())
                                == Ok(false) =>
                    {
                        ReverseItemOutcome::AlreadyRestored
                    }
                    Err(VfsError::AlreadyExists { .. }) => {
                        ReverseItemOutcome::Refused(ReverseRefusal::DestinationOccupied)
                    }
                    Err(VfsError::NotFound { .. }) => {
                        ReverseItemOutcome::Refused(ReverseRefusal::BackupMissing)
                    }
                    Err(error) => ReverseItemOutcome::Failed(error),
                };
            }
            match provider.restore_backup_if_proof_matches(
                target.path(),
                backup.tag(),
                proof,
                rollback_tag,
            ) {
                Ok(GuardedBackupRestoreOutcome::Restored) => {
                    ReverseItemOutcome::ReplacementRestored
                }
                // Interrupted after the new file went and before the old one
                // got its name back.
                Ok(GuardedBackupRestoreOutcome::Stale)
                    if mode == ReverseExecutionMode::RecoveredUncertain
                        && matches!(
                            provider.metadata_no_follow(target.path()),
                            Err(VfsError::NotFound { .. })
                        ) =>
                {
                    match provider.restore_undo_backup(target.path(), backup.tag()) {
                        Ok(()) => ReverseItemOutcome::ReplacementRestored,
                        Err(VfsError::NotFound { .. }) => {
                            ReverseItemOutcome::Refused(ReverseRefusal::Stale)
                        }
                        Err(error) => ReverseItemOutcome::Failed(error),
                    }
                }
                Ok(GuardedBackupRestoreOutcome::Stale) => {
                    ReverseItemOutcome::Refused(ReverseRefusal::Stale)
                }
                Ok(GuardedBackupRestoreOutcome::BackupMissing)
                    if mode != ReverseExecutionMode::Fresh =>
                {
                    ReverseItemOutcome::AlreadyRestored
                }
                Ok(GuardedBackupRestoreOutcome::BackupMissing) => {
                    ReverseItemOutcome::Refused(ReverseRefusal::BackupMissing)
                }
                Err(error) => ReverseItemOutcome::Failed(error),
            }
        }
        ReversePlanItem::RestoreTrashed { original, receipt } => {
            if original.provider() != provider_identity {
                return ReverseItemOutcome::Refused(ReverseRefusal::ProviderIdentityMismatch);
            }
            if mode == ReverseExecutionMode::RecoveredCheckpointed {
                return ReverseItemOutcome::AlreadyTrashRestored;
            }
            let Some(trash) = trash else {
                return ReverseItemOutcome::Refused(ReverseRefusal::Unsupported);
            };
            match provider.to_os_path(original.path()) {
                Ok(path) if path == receipt.original_path() => {}
                Ok(_) => return ReverseItemOutcome::Refused(ReverseRefusal::Stale),
                Err(VfsError::Unsupported { .. }) => {
                    return ReverseItemOutcome::Refused(ReverseRefusal::Unsupported);
                }
                Err(error) => return ReverseItemOutcome::Failed(error),
            }
            match trash.restore(receipt) {
                Ok(()) => ReverseItemOutcome::TrashRestored,
                Err(TrashRestoreError::MissingOrSpent { .. })
                    if mode == ReverseExecutionMode::RecoveredUncertain
                        && provider.metadata_no_follow(original.path()).is_ok() =>
                {
                    ReverseItemOutcome::AlreadyTrashRestored
                }
                Err(error) => match trash_refusal(&error) {
                    Some(reason) => ReverseItemOutcome::Refused(reason),
                    None => ReverseItemOutcome::TrashFailed(error),
                },
            }
        }
        ReversePlanItem::RestoreCrossVolumeMove {
            from,
            to,
            proof,
            tag,
            backup,
            rollback_tag,
        } => execute_restore_cross_volume_move(
            from,
            to,
            proof,
            tag,
            backup.as_ref(),
            rollback_tag.as_ref(),
            provider_identity,
            provider,
            mode,
            folders,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_restore_cross_volume_move(
    from: &EffectPath,
    to: &EffectPath,
    proof: &MutationProof,
    tag: &UndoBackupTag,
    backup: Option<&BackupOwnership>,
    rollback_tag: Option<&UndoBackupTag>,
    provider_identity: &ProviderIdentity,
    provider: &dyn VfsProvider,
    mode: ReverseExecutionMode,
    folders: &quickthorn_platform::file_batch::FolderBatch,
) -> ReverseItemOutcome {
    if from.provider() != provider_identity
        || to.provider() != provider_identity
        || backup.is_some_and(|b| b.destination() != to)
    {
        return ReverseItemOutcome::Refused(ReverseRefusal::ProviderIdentityMismatch);
    }
    if mode == ReverseExecutionMode::Fresh && backup.is_none() {
        if let Some(result) =
            provider.try_return_moved_file_in(to.path(), from.path(), proof, folders)
        {
            return match result {
                Ok(GuardedRelocationOutcome::Relocated) => ReverseItemOutcome::Relocated,
                Ok(GuardedRelocationOutcome::Stale) => {
                    ReverseItemOutcome::Refused(ReverseRefusal::Stale)
                }
                Err(error) => ReverseItemOutcome::Failed(error),
            };
        }
    }
    match provider.mutation_proof_matches(to.path(), proof) {
        Ok(true) => {}
        Ok(false) => return ReverseItemOutcome::Refused(ReverseRefusal::Stale),
        Err(VfsError::NotFound { .. }) => {
            if mode != ReverseExecutionMode::Fresh
                && provider.metadata_no_follow(from.path()).is_ok()
            {
                return ReverseItemOutcome::AlreadyRelocated;
            }
            return ReverseItemOutcome::Refused(ReverseRefusal::Missing);
        }
        Err(error) => return ReverseItemOutcome::Failed(error),
    }
    let meta = match provider.metadata_no_follow(to.path()) {
        Ok(meta) => meta,
        Err(VfsError::NotFound { .. }) => {
            return ReverseItemOutcome::Refused(ReverseRefusal::Missing)
        }
        Err(error) => return ReverseItemOutcome::Failed(error),
    };
    if meta.file_type != FileType::File {
        return ReverseItemOutcome::Refused(ReverseRefusal::Unsupported);
    }

    // Names what a power cut leaves half written, so that a resumed undo can
    // clear it away.
    let staging_tag = StagingTag::new(tag.as_str()).ok();
    if let (true, Some(staging_tag)) = (mode != ReverseExecutionMode::Fresh, &staging_tag) {
        if let Err(error) = provider.discard_incomplete(from.path(), staging_tag) {
            return ReverseItemOutcome::Failed(error);
        }
    }
    let quick = provider.copy_batch(
        &[CopyBatchItem {
            source: to.path(),
            dest: from.path(),
            staging_tag: staging_tag.as_ref(),
        }],
        CopyBatchOptions {
            no_replace: true,
            ..CopyBatchOptions::default()
        },
        true,
        &|| false,
    );
    match quick.and_then(|mut outcomes| outcomes.pop().flatten()) {
        Some(Ok(_)) => {}
        Some(Err(VfsError::AlreadyExists { .. })) => {
            return ReverseItemOutcome::Refused(ReverseRefusal::DestinationOccupied);
        }
        // Too large for the quick way, or it did not work: byte by byte.
        _ => {
            if let Err(outcome) = stream_back(from, to, &meta, staging_tag, provider) {
                return outcome;
            }
        }
    }

    if let Some(backup) = backup {
        let Some(rollback_tag) = rollback_tag else {
            return ReverseItemOutcome::Refused(ReverseRefusal::Unsupported);
        };
        match provider.restore_backup_if_proof_matches(to.path(), backup.tag(), proof, rollback_tag)
        {
            Ok(GuardedBackupRestoreOutcome::Restored) => ReverseItemOutcome::ReplacementRestored,
            Ok(GuardedBackupRestoreOutcome::Stale) => {
                ReverseItemOutcome::Refused(ReverseRefusal::Stale)
            }
            Ok(GuardedBackupRestoreOutcome::BackupMissing) => {
                ReverseItemOutcome::Refused(ReverseRefusal::BackupMissing)
            }
            Err(error) => ReverseItemOutcome::Failed(error),
        }
    } else {
        match provider.delete_if_proof_matches(to.path(), DeleteMode::Single, proof, tag) {
            Ok(GuardedDeleteOutcome::Deleted) => ReverseItemOutcome::Relocated,
            Ok(GuardedDeleteOutcome::Stale) => ReverseItemOutcome::Refused(ReverseRefusal::Stale),
            Err(VfsError::NotFound { .. }) => ReverseItemOutcome::Refused(ReverseRefusal::Missing),
            Err(error) => ReverseItemOutcome::Failed(error),
        }
    }
}

/// Copy `to` back to the vacant `from` through a stream, with its time.
fn stream_back(
    from: &EffectPath,
    to: &EffectPath,
    meta: &Metadata,
    staging_tag: Option<StagingTag>,
    provider: &dyn VfsProvider,
) -> Result<(), ReverseItemOutcome> {
    let mut reader = provider.read(to.path()).map_err(|error| match error {
        VfsError::NotFound { .. } => ReverseItemOutcome::Refused(ReverseRefusal::Missing),
        error => ReverseItemOutcome::Failed(error),
    })?;
    let occupied = |error| match error {
        VfsError::AlreadyExists { .. } => {
            ReverseItemOutcome::Refused(ReverseRefusal::DestinationOccupied)
        }
        error => ReverseItemOutcome::Failed(error),
    };
    let mut writer = provider
        .write(
            from.path(),
            WriteOptions {
                staging_tag,
                require_proof: false,
                no_replace: true,
                direct_new_file: false,
            },
        )
        .map_err(occupied)?;
    let mut buf = [0_u8; 64 * 1024];
    loop {
        match reader.read(&mut buf).map_err(ReverseItemOutcome::Failed)? {
            0 => break,
            n => writer
                .write(&buf[..n])
                .map_err(ReverseItemOutcome::Failed)?,
        };
    }
    writer
        .carry_rest(&reader)
        .map_err(ReverseItemOutcome::Failed)?;
    drop(reader);
    writer.finish().map_err(occupied)?;
    // Whole seconds only, so just for a place that did not take the exact time.
    let dated = provider
        .metadata(from.path())
        .ok()
        .and_then(|now| now.mtime);
    if let Some(mtime) = meta.mtime.filter(|&mtime| dated != Some(mtime)) {
        let _ = provider.set_attributes(
            from.path(),
            &SetAttributesRequest {
                mtime: Some(mtime),
                ..SetAttributesRequest::default()
            },
        );
    }
    Ok(())
}

fn trash_refusal(error: &TrashRestoreError) -> Option<ReverseRefusal> {
    match error {
        TrashRestoreError::Collision { .. } => Some(ReverseRefusal::DestinationOccupied),
        TrashRestoreError::MissingOrSpent { .. } => Some(ReverseRefusal::Missing),
        TrashRestoreError::Ambiguous { .. } => Some(ReverseRefusal::Stale),
        TrashRestoreError::UnsupportedReceipt { .. }
        | TrashRestoreError::CrossVolume { .. }
        | TrashRestoreError::OriginalVolumeUnavailable { .. }
        | TrashRestoreError::Unsupported { .. }
        | TrashRestoreError::Refused { .. } => Some(ReverseRefusal::Unsupported),
        TrashRestoreError::Io { .. } => None,
    }
}

#[cfg(test)]
mod move_order_tests {
    use super::*;
    use crate::UndoOrigin;
    use quickthorn_api::JobId;

    fn moves(overlap: bool) -> ReversePlan {
        let path = |value: String| {
            EffectPath::new(
                ProviderIdentity::new("test:move-order"),
                VPath::parse(&value).expect("path"),
            )
        };
        let effects = (0..128)
            .map(|i| UndoEffect::MovedCrossVolume {
                from: path(format!("/C/{}/{}", i / 32, i)),
                to: path(if overlap && i == 0 {
                    "/C/3/127/child".to_owned()
                } else {
                    format!("/S/{}/{}", i / 32, i)
                }),
                proof: MutationProof::new(1, [i as u8; 16]),
                backup: None,
            })
            .collect();
        plan_reversal(&UndoReceipt::new(
            JobId::new(1),
            UndoOrigin::Move,
            1,
            effects,
        ))
        .expect("plan")
    }

    #[test]
    fn separate_folders_share_each_flush_and_keep_their_proofs_and_tags() {
        let original = moves(false);
        let ordered = original.clone().spread_moves();
        for (i, item) in ordered.items().iter().enumerate() {
            assert_eq!(item, &original.items()[i % 4 * 32 + i / 4]);
        }
        assert_eq!(ordered, moves(false).spread_moves());
        let batch = |plan: &ReversePlan| {
            plan.items()
                .iter()
                .cloned()
                .map(|item| (item, false))
                .collect::<Vec<_>>()
        };
        assert!(separate_move_folders(&batch(&ordered), 4));
        assert!(!separate_move_folders(&batch(&original), 4));
    }

    #[test]
    fn batches_stop_at_the_first_conflict_in_either_direction() {
        let mut plan = moves(true);
        assert_eq!(independent(plan.items(), 64), 64);
        assert_eq!(independent(plan.items(), 128), 127);
        plan.items.reverse();
        assert_eq!(independent(plan.items(), 128), 127);
        plan.items[25] = plan.items[3].clone();
        assert_eq!(independent(plan.items(), 128), 25);
    }

    #[test]
    fn a_move_back_and_the_file_it_had_replaced_run_as_one_pair() {
        let effect = |i: usize| {
            let path = |text: String| {
                EffectPath::new(ProviderIdentity::new("test"), VPath::parse(&text).unwrap())
            };
            let target = path(format!("/to/{i}"));
            let tag = UndoBackupTag::new(format!("j1-i{i}")).unwrap();
            [
                UndoEffect::Replaced {
                    target: target.clone(),
                    backup: BackupOwnership::new(JobId::new(1), i, target.clone(), tag),
                    proof: MutationProof::new(0, [0; MutationProof::TOKEN_LEN]),
                },
                UndoEffect::Relocated {
                    from: path(format!("/from/{i}")),
                    to: target,
                    identity: RelocationIdentity::new("id").unwrap(),
                },
            ]
        };
        let effects = (0..40).flat_map(effect).collect();
        let receipt = UndoReceipt::new(JobId::new(1), UndoOrigin::Move, 1, effects);
        let items = plan_reversal(&receipt).expect("plan").items;
        assert_eq!(independent(&items, 64), 64);
        assert!(completes(&items[0], &items[1]) && !completes(&items[1], &items[2]));
        // Half a pair on its own is still work of its own.
        assert_eq!(independent(&items[1..], 64), 64);
        // A window holds whole pairs, also when it has room for one half only.
        assert_eq!(window(&items, 63), 62);
        assert_eq!(window(&items, 1), 2);
        assert_eq!(window(&items[1..], 1), 1);
        assert_eq!(window(&items, 80), 80);
        // The same place twice is not.
        let twice = [&items[..2], &items[..2]].concat();
        assert_eq!(independent(&twice, 64), 2);
    }

    #[test]
    fn a_step_that_depends_on_another_keeps_its_place() {
        // The last item brings back a file from beneath the place of the first.
        let mut plan = moves(true);
        let last = plan.items()[127].clone();
        assert_eq!(plan.clone().spread_moves().items()[127], last);
        // Everything after such an item stays in order too.
        plan.items.swap(1, 127);
        assert_eq!(plan.clone().spread_moves(), plan);
    }
}
