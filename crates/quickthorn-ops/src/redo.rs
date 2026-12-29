//! What an undone step's redo does: which undone receipts have a provable
//! forward action, the forward plan, and the one item kind only redo uses.
//!
//! A redo entry holds the receipt its undo job reversed completely, re-keyed
//! by that undo job. Redo replays the receipt's effects forward, in their
//! original order, under the same guards as undo: a relocation moves the
//! exact recorded entry back only while its relocation identity still
//! matches and the destination is vacant; an undone mkdir creates its
//! directories again, parents first, refusing an occupied path. Nothing else
//! is redone, because undo keeps no copy of what it removed.

use std::collections::HashSet;

use quickthorn_vfs::{VPath, VfsError, VfsProvider};

use crate::reverse::reverse_tag;
use crate::{
    ProviderIdentity, ReverseItemOutcome, ReversePlan, ReversePlanError, ReversePlanItem,
    ReversePreflightError, ReverseRefusal, UndoEffect, UndoOrigin, UndoReceipt,
};

const REPLACED_REASON: &str = "Undo put the replaced files back; Redo cannot replace them again";
const TRASHED_REASON: &str = "Undo restored the items from Trash; Redo cannot trash them again";
const COPIED_REASON: &str = "Undo removed the copied files; Redo cannot recreate them";
const CREATED_FILE_REASON: &str = "Undo removed the new file; Redo cannot recreate it";
const PACKED_REASON: &str = "Undo removed the archive; Redo cannot rebuild it";
const CREATED_REASON: &str = "Undo removed the created files; Redo cannot recreate them";
// Attribute changes have no undo, so this is reached only defensively.
const ATTRIBUTES_REASON: &str = "Redo cannot repeat attribute changes";
const SPLIT_REASON: &str = "Undo removed the split parts; Redo cannot recreate them";
const COMBINED_REASON: &str = "Undo removed the combined file; Redo cannot recreate it";
const CROSS_VOLUME_MOVE_REASON: &str =
    "Undo moved the files back across volumes; Redo cannot repeat a cross-volume move";

/// Why the completely undone `receipt` cannot be redone, or `None` when every
/// effect has a provable forward action.
pub(crate) fn redo_unavailable_reason(receipt: &UndoReceipt) -> Option<&'static str> {
    let effects = receipt.effects();
    let all = |kind: fn(&UndoEffect) -> bool| !effects.is_empty() && effects.iter().all(kind);
    if all(is_relocated) || (receipt.origin() == UndoOrigin::Mkdir && all(is_created)) {
        return None;
    }
    if effects
        .iter()
        .any(|e| matches!(e, UndoEffect::Replaced { .. }))
    {
        return Some(REPLACED_REASON);
    }
    if effects
        .iter()
        .any(|e| matches!(e, UndoEffect::Trashed { .. }))
    {
        return Some(TRASHED_REASON);
    }
    if effects.iter().any(|e| {
        matches!(
            e,
            UndoEffect::MovedCrossVolume { .. } | UndoEffect::MovedCrossVolumeDir { .. }
        )
    }) {
        return Some(CROSS_VOLUME_MOVE_REASON);
    }
    Some(match receipt.origin() {
        UndoOrigin::Copy => COPIED_REASON,
        UndoOrigin::CreateFile => CREATED_FILE_REASON,
        UndoOrigin::Pack => PACKED_REASON,
        UndoOrigin::Unpack => "Undo removed the extracted files; Redo cannot recreate them",
        UndoOrigin::ChangeAttributes => ATTRIBUTES_REASON,
        UndoOrigin::SplitFile => SPLIT_REASON,
        UndoOrigin::CombineFiles => COMBINED_REASON,
        _ => CREATED_REASON,
    })
}

fn is_relocated(effect: &UndoEffect) -> bool {
    matches!(effect, UndoEffect::Relocated { .. })
}

fn is_created(effect: &UndoEffect) -> bool {
    matches!(effect, UndoEffect::Created { .. })
}

/// Plan the forward replay of a completely undone receipt, in effect order.
pub(crate) fn plan_redo(receipt: &UndoReceipt) -> Result<ReversePlan, ReversePlanError> {
    let items = receipt.effects().iter().enumerate();
    let items = items.map(|(index, effect)| forward_item(receipt, index, effect));
    Ok(ReversePlan::from_items(items.collect::<Result<_, _>>()?))
}

/// The forward action repeating one undone effect.
fn forward_item(
    receipt: &UndoReceipt,
    effect_index: usize,
    effect: &UndoEffect,
) -> Result<ReversePlanItem, ReversePlanError> {
    Ok(match effect {
        UndoEffect::Relocated { from, to, identity } => ReversePlanItem::Relocate {
            source: from.clone(),
            destination: to.clone(),
            identity: identity.clone(),
            guard_tag: reverse_tag("rq", receipt, effect_index)?,
        },
        UndoEffect::Created { target, .. } if receipt.origin() == UndoOrigin::Mkdir => {
            ReversePlanItem::CreateDirectory {
                target: target.clone(),
            }
        }
        _ => return Err(ReversePlanError::UnsupportedEffect { effect_index }),
    })
}

/// Every directory a plan creates must be vacant, on this provider, under a
/// parent that exists or that an earlier item creates.
pub(crate) fn preflight_created_directories(
    plan: &ReversePlan,
    provider_identity: &ProviderIdentity,
    provider: &dyn VfsProvider,
) -> Result<(), ReversePreflightError> {
    let mut created: HashSet<&VPath> = HashSet::new();
    for (item_index, item) in plan.items().iter().enumerate() {
        let ReversePlanItem::CreateDirectory { target } = item else {
            continue;
        };
        let refuse = |reason| Err(ReversePreflightError::Refused { item_index, reason });
        if target.provider() != provider_identity {
            return refuse(ReverseRefusal::ProviderIdentityMismatch);
        }
        let path = target.path();
        if created.contains(path) || occupied(provider, path, item_index)? {
            return refuse(ReverseRefusal::DestinationOccupied);
        }
        let parent = parent(path);
        if !created.contains(&parent) && !occupied(provider, &parent, item_index)? {
            return refuse(ReverseRefusal::Missing);
        }
        created.insert(path);
    }
    Ok(())
}

pub(crate) fn parent(path: &VPath) -> VPath {
    let segments = path.segments();
    VPath::from_segments(segments[..segments.len().saturating_sub(1)].to_vec())
}

fn occupied(
    provider: &dyn VfsProvider,
    path: &VPath,
    item_index: usize,
) -> Result<bool, ReversePreflightError> {
    match provider.metadata_no_follow(path) {
        Ok(_) => Ok(true),
        Err(VfsError::NotFound { .. }) => Ok(false),
        Err(error) => Err(ReversePreflightError::Failed { item_index, error }),
    }
}

/// Create one directory; the provider refuses an occupied path atomically.
pub(crate) fn create_directory(
    target: &crate::EffectPath,
    provider_identity: &ProviderIdentity,
    provider: &dyn VfsProvider,
) -> ReverseItemOutcome {
    if target.provider() != provider_identity {
        return ReverseItemOutcome::Refused(ReverseRefusal::ProviderIdentityMismatch);
    }
    match provider.mkdir(target.path()) {
        Ok(()) => ReverseItemOutcome::DirectoryCreated,
        Err(VfsError::AlreadyExists { .. }) => {
            ReverseItemOutcome::Refused(ReverseRefusal::DestinationOccupied)
        }
        Err(VfsError::NotFound { .. }) => ReverseItemOutcome::Refused(ReverseRefusal::Missing),
        Err(error) => ReverseItemOutcome::Failed(error),
    }
}

#[cfg(test)]
mod tests {
    use quickthorn_api::JobId;
    use quickthorn_vfs::{MutationProof, VPath};

    use super::redo_unavailable_reason;
    use crate::{EffectPath, ProviderIdentity, UndoEffect, UndoOrigin, UndoReceipt};

    #[test]
    fn an_undone_split_names_its_parts_rather_than_created_files() {
        let part = |name: &str| UndoEffect::Created {
            target: EffectPath::new(
                ProviderIdentity::new("fake:redo"),
                VPath::parse(name).expect("valid path"),
            ),
            proof: MutationProof::new(1, [7; MutationProof::TOKEN_LEN]),
        };
        let receipt = UndoReceipt::new(
            JobId::new(3),
            UndoOrigin::SplitFile,
            3,
            vec![part("/big.001"), part("/big.002")],
        );
        assert_eq!(
            redo_unavailable_reason(&receipt),
            Some("Undo removed the split parts; Redo cannot recreate them")
        );
    }
}
