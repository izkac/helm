//! Binding writes against resolved configuration and an already loaded favorite cache.
use serde_json::Value;

use super::{
    default_keymap_from_attached_stores, default_keymap_from_attached_stores_with_variant,
    parse_chord_sequence, Binding, Chord, Key, Keymap, KeymapSources, KeymapVariant, UserOverrides,
};
use crate::{CoreError, FavoriteError, FavoriteSnapshot, Registry, Result};

/// Validate and persist one override without opening a workspace or reading favorites.
/// Sources use attached-store policy: absent settings never consult ambient config.
/// The returned overrides let a host refresh its scoped picker bindings.
pub fn rebind_key<C>(
    sources: KeymapSources<'_>,
    variant: KeymapVariant,
    registry: &Registry<C>,
    favorites: std::result::Result<&FavoriteSnapshot, &FavoriteError>,
    chord: &str,
    command: &str,
    args: Value,
) -> Result<(Vec<String>, UserOverrides)> {
    let (displaced, _, overrides) =
        rebind_key_detailed(sources, variant, registry, favorites, chord, command, args)?;
    Ok((displaced, overrides))
}

/// Persist a binding and report complete prior arguments in the active map.
pub fn rebind_key_detailed<C>(
    sources: KeymapSources<'_>,
    variant: KeymapVariant,
    registry: &Registry<C>,
    favorites: std::result::Result<&FavoriteSnapshot, &FavoriteError>,
    chord: &str,
    command: &str,
    args: Value,
) -> Result<(
    Vec<String>,
    Vec<quickthorn_api::DisplacedCommandBinding>,
    UserOverrides,
)> {
    let sequence = parse_chord_sequence(chord)?;
    let picker = super::picker::is_picker_action(command);
    if picker {
        super::picker::audit_sequence(&sequence)?;
        if !args.is_null() {
            return Err(CoreError::InvalidArguments {
                id: command.into(),
                message: "field `args` is not allowed in a picker binding".into(),
            });
        }
    } else {
        registry
            .validate_binding_args(command, &args)
            .map_err(|error| match error {
                CoreError::InvalidArguments { id, message } if args.is_null() => {
                    CoreError::InvalidArguments {
                        id,
                        message: format!(
                            "a key binding dispatches with no arguments, but this command \
                             requires them ({message})"
                        ),
                    }
                }
                other => other,
            })?;
        if !args.is_null() {
            let captured: quickthorn_api::FavoriteBindingArgs =
                serde_json::from_value(args.clone()).map_err(|error| {
                    CoreError::InvalidArguments {
                        id: command.into(),
                        message: error.to_string(),
                    }
                })?;
            audit_favorite_sequence(&sequence, chord)?;
            let snapshot = favorites.map_err(|error| CoreError::from(error.clone()))?;
            if !snapshot
                .entries()
                .iter()
                .any(|record| record.id == captured.id)
            {
                return Err(FavoriteError::NotFound { id: captured.id }.into());
            }
        }
    }
    let store = sources
        .user
        .ok_or_else(|| CoreError::KeymapIo("no user keymap store configured".into()))?;
    let mut overrides = store.load(crate::phase2a_catalog())?;
    let prior = if picker {
        super::picker::compose_picker(overrides.layer(), variant)?
    } else {
        match variant {
            KeymapVariant::Base => default_keymap_from_attached_stores(sources),
            variant => default_keymap_from_attached_stores_with_variant(sources, variant),
        }?
        .keymap
    };
    if !picker {
        if let Some((prefix, binding)) = shadowing_prefix(&prior, &sequence) {
            return Err(CoreError::InvalidChord {
                chord: chord.into(),
                reason: format!(
                    "`{}` is already bound to `{}`, so this longer sequence could never \
                     fire — a chord that resolves on its own never waits for the next key",
                    super::display_sequence(&prefix),
                    binding.command
                ),
            });
        }
    }
    let displaced = displaced_by_rebind(&prior, &sequence, command);
    let displaced_bindings =
        displaced_binding_details(&prior, &sequence, command, &args, registry, favorites);
    let binding = Binding {
        command: command.into(),
        args,
    };
    if picker {
        overrides.set_picker_binding(sequence, binding);
    } else {
        overrides.set_binding(sequence, binding);
    }
    super::picker::compose_picker(overrides.layer(), variant)?;
    store.save(&overrides)?;
    Ok((displaced, displaced_bindings, overrides))
}

/// Exact replacement and newly shadowed longer bindings in the active composition.
fn displaced_by_rebind(composed: &Keymap, sequence: &[Chord], new_command: &str) -> Vec<String> {
    let mut displaced: Vec<String> = composed
        .bindings()
        .filter(|(bound, _)| bound.starts_with(sequence))
        .filter(|(bound, _)| shadowing_prefix(composed, bound).is_none())
        .map(|(_, binding)| binding.command.clone())
        .filter(|id| id != new_command)
        .collect();
    displaced.sort();
    displaced.dedup();
    displaced
}

/// An already-bound proper prefix makes a longer sequence unreachable.
pub(super) fn shadowing_prefix<'a>(
    keymap: &'a Keymap,
    sequence: &[Chord],
) -> Option<(Vec<Chord>, &'a Binding)> {
    (1..sequence.len()).find_map(|len| {
        keymap
            .bindings()
            .find(|(bound, _)| *bound == &sequence[..len])
            .map(|(bound, binding)| (bound.to_vec(), binding))
    })
}

/// Arguments distinguish favorite A from favorite B even on the same command.
pub(super) fn displaced_binding_details<C>(
    composed: &Keymap,
    sequence: &[Chord],
    command: &str,
    args: &Value,
    registry: &Registry<C>,
    favorites: std::result::Result<&FavoriteSnapshot, &FavoriteError>,
) -> Vec<quickthorn_api::DisplacedCommandBinding> {
    let mut details: Vec<_> = composed
        .bindings()
        .filter(|(bound, binding)| {
            bound.starts_with(sequence)
                && (*bound == sequence || shadowing_prefix(composed, bound).is_none())
                && !(*bound == sequence && binding.command == command && binding.args == *args)
        })
        .map(|(bound, binding)| quickthorn_api::DisplacedCommandBinding {
            command: binding.command.clone(),
            binding: super::details::binding_detail(
                registry,
                favorites,
                bound,
                binding,
                composed.binding_is_user(bound),
            ),
        })
        .collect();
    details.sort_by(|a, b| {
        a.binding
            .chord
            .cmp(&b.binding.chord)
            .then(a.command.cmp(&b.command))
    });
    details
}

/// Favorite captures need a safe initial stroke; later strokes keep the grammar.
pub(super) fn audit_favorite_sequence(sequence: &[Chord], chord: &str) -> Result<()> {
    let initial = sequence.first().ok_or_else(|| CoreError::InvalidChord {
        chord: chord.into(),
        reason: "empty chord sequence".into(),
    })?;
    if !(initial.modifiers.ctrl
        || initial.modifiers.alt
        || initial.modifiers.meta
        || matches!(initial.key, Key::Function(1..=12)))
    {
        return Err(CoreError::InvalidChord {
            chord: chord.into(),
            reason: "a favorite binding must start with Ctrl, Alt, Meta or F1-F12".into(),
        });
    }
    Ok(())
}
