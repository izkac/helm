//! Shared cache-only classification for preview, rebind receipts and listings.
use quickthorn_api::{
    CommandBindingDetail, FavoriteBindingArgs, FavoriteBindingTarget, FavoriteTarget,
};

use super::{display_sequence, Binding, Chord};
use crate::{FavoriteError, FavoriteSnapshot, Registry};

/// Index the effective map once per observation, by exact safe favorite ID.
pub(crate) fn favorite_bindings(
    keymap: &super::Keymap,
) -> std::collections::HashMap<String, Vec<String>> {
    let mut bindings: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for (sequence, binding) in keymap.bindings() {
        if binding.command != "hotlist.go" {
            continue;
        }
        let Ok(args) = serde_json::from_value::<FavoriteBindingArgs>(binding.args.clone()) else {
            continue;
        };
        if crate::favorites::validate_id(&args.id).is_err() {
            continue;
        }
        bindings
            .entry(args.id)
            .or_default()
            .push(display_sequence(sequence));
    }
    for chords in bindings.values_mut() {
        chords.sort();
    }
    bindings
}

pub fn binding_target<C>(
    registry: &Registry<C>,
    favorites: std::result::Result<&FavoriteSnapshot, &FavoriteError>,
    binding: &Binding,
    user: bool,
) -> Option<FavoriteBindingTarget> {
    if binding.args.is_null() || !user {
        return None;
    }
    if let Err(error) = registry.validate_binding_args(&binding.command, &binding.args) {
        return Some(FavoriteBindingTarget::Unsupported {
            reason: error.to_string(),
        });
    }
    if binding.command != "hotlist.go" {
        return None;
    }
    let captured: FavoriteBindingArgs = match serde_json::from_value(binding.args.clone()) {
        Ok(captured) => captured,
        Err(error) => {
            return Some(FavoriteBindingTarget::Unsupported {
                reason: error.to_string(),
            })
        }
    };
    let id = captured.id;
    let snapshot = match favorites {
        Ok(snapshot) => snapshot,
        Err(error) => {
            return Some(FavoriteBindingTarget::Unavailable {
                id,
                diagnostic: error.to_string(),
            })
        }
    };
    let Some(record) = snapshot.get_id(&id) else {
        return Some(FavoriteBindingTarget::Missing { id });
    };
    // A pair never holds an unresolved side, so it is an ordinary target here.
    Some(match record.folder_target() {
        Some(FavoriteTarget::UnresolvedLegacy { reason, .. }) => {
            FavoriteBindingTarget::NeedsRepair {
                id,
                name: record.name.clone(),
                reason: reason.clone(),
            }
        }
        _ => FavoriteBindingTarget::Favorite {
            id,
            name: record.name.clone(),
        },
    })
}

pub fn binding_detail<C>(
    registry: &Registry<C>,
    favorites: std::result::Result<&FavoriteSnapshot, &FavoriteError>,
    sequence: &[Chord],
    binding: &Binding,
    user: bool,
) -> CommandBindingDetail {
    CommandBindingDetail {
        chord: display_sequence(sequence),
        args: binding.args.clone(),
        target: binding_target(registry, favorites, binding, user),
    }
}
