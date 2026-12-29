//! Preview uses the same resolved-store policy and borrowed cache as writes.
use quickthorn_api::{
    BindingPreview, BindingPreviewComposition, BindingPreviewHost, BindingPreviewMap,
};
use serde_json::Value;

use super::{
    default_keymap_from_attached_stores_with_variant, display_sequence, parse_chord_sequence,
    Binding, KeymapSources, KeymapVariant,
};
use crate::{FavoriteError, FavoriteSnapshot, Registry, Result};

/// Audit a proposal without changing bindings or reading the favorite store.
pub fn binding_preview<C>(
    sources: KeymapSources<'_>,
    registry: &Registry<C>,
    favorites: std::result::Result<&FavoriteSnapshot, &FavoriteError>,
    chord: &str,
    command: &str,
    args: Value,
    host: Option<BindingPreviewHost>,
) -> Result<BindingPreview> {
    let sequence = parse_chord_sequence(chord)?;
    registry.validate_args(command, &args)?;
    if !args.is_null() && registry.validate_binding_args(command, &args).is_ok() {
        super::rebind::audit_favorite_sequence(&sequence, chord)?;
    }
    let proposed = Binding {
        command: command.into(),
        args: args.clone(),
    };
    let target = super::binding_target(registry, favorites, &proposed, true);
    let mut compositions = Vec::new();
    for (composition, variant) in [
        (BindingPreviewComposition::Desktop, KeymapVariant::Base),
        (BindingPreviewComposition::Terminal, KeymapVariant::Terminal),
    ] {
        let composed = default_keymap_from_attached_stores_with_variant(sources, variant)?;
        let map = &composed.keymap;
        let displaced_bindings = super::rebind::displaced_binding_details(
            map, &sequence, command, &args, registry, favorites,
        );
        let shadowing_prefix =
            super::rebind::shadowing_prefix(map, &sequence).map(|(prefix, binding)| {
                quickthorn_api::DisplacedCommandBinding {
                    command: binding.command.clone(),
                    binding: super::binding_detail(
                        registry,
                        favorites,
                        &prefix,
                        binding,
                        map.binding_is_user(&prefix),
                    ),
                }
            });
        let quick_key_overlap = if !args.is_null()
            && registry.validate_binding_args(command, &args).is_ok()
        {
            let proposed: quickthorn_api::FavoriteBindingArgs =
                serde_json::from_value(args.clone()).map_err(|error| {
                    crate::CoreError::InvalidArguments {
                        id: command.into(),
                        message: error.to_string(),
                    }
                })?;
            favorites.ok().and_then(|snapshot| {
                snapshot.entries().iter().find_map(|record| {
                    let slot = record.quick_key?;
                    let chord = format!("{}+{slot}", composed.picker_bindings.quick_key_modifier);
                    (record.id != proposed.id && display_sequence(&sequence) == chord).then(|| {
                        quickthorn_api::BindingQuickKeyOverlap {
                            slot,
                            chord,
                            id: record.id.clone(),
                            name: record.name.clone(),
                        }
                    })
                })
            })
        } else {
            None
        };
        compositions.push(BindingPreviewMap {
            composition,
            displaced_bindings,
            shadowing_prefix,
            quick_key_overlap,
        });
    }
    let chord = display_sequence(&sequence);
    let host_warnings = host
        .map(|host| host_warnings(host, &chord))
        .unwrap_or_default();
    Ok(BindingPreview {
        chord,
        command: command.into(),
        args,
        target,
        compositions,
        host_warnings,
    })
}

/// Narrow documented defaults, advisory only: no key injection or delivery claim.
/// Linux desktop/window-manager configurations have no universal table.
fn host_warnings(host: BindingPreviewHost, chord: &str) -> Vec<quickthorn_api::BindingHostWarning> {
    let (rows, documentation): (&[(&str, &str)], &str) = match host {
        BindingPreviewHost::Windows => (&[
            ("Meta+L", "lock the session"),
            ("Meta+D", "show or hide the desktop"),
            ("Alt+Tab", "switch active windows"),
            ("Ctrl+Alt+Delete", "open the security screen"),
        ], "https://support.microsoft.com/en-us/accessibility/windows/keyboard-shortcuts-in-windows"),
        BindingPreviewHost::Macos => (&[
            ("Meta+Space", "open Spotlight or the configured input-source action"),
            ("Meta+Tab", "switch active applications"),
        ], "https://support.apple.com/en-ie/102650"),
        BindingPreviewHost::Linux => return Vec::new(),
    };
    rows.iter()
        .filter(|(bound, _)| *bound == chord)
        .map(|(_, action)| quickthorn_api::BindingHostWarning {
            host,
            chord: chord.into(),
            reason: format!(
                "The host documents this shortcut to {action}; it may intercept it before Quickthorn."
            ),
            documentation: documentation.into(),
        })
        .collect()
}
