//! The picker-scoped actions (the two transfer actions and the favorite-places
//! pair, Add both panes and Undo open keys) belong to the folder picker, never
//! the registry.
use std::collections::{HashMap, HashSet};

use super::{display_sequence, parse_chord_sequence, Binding, Chord, Key, Keymap, KeymapVariant};
use crate::error::{CoreError, Result};

pub(crate) const COPY_HERE: &str = "folders.copy_here";
pub(crate) const MOVE_HERE: &str = "folders.move_here";
pub(crate) const PAIR_CURRENT_TABS: &str = "folders.pair_current_tabs";
pub(crate) const PAIR_SWAPPED: &str = "folders.pair_swapped";
pub(crate) const ADD_BOTH_PANES: &str = "folders.add_both_panes";
pub(crate) const UNDO_OPEN: &str = "folders.undo_open";
pub(crate) const SHOW_TARGET: &str = "folders.show_target";

pub(crate) fn is_picker_action(id: &str) -> bool {
    matches!(
        id,
        COPY_HERE
            | MOVE_HERE
            | PAIR_CURRENT_TABS
            | PAIR_SWAPPED
            | ADD_BOTH_PANES
            | UNDO_OPEN
            | SHOW_TARGET
    )
}

/// The shared audit protects keys the picker already owns for editing,
/// navigation, opening, quick slots and terminal-safe actions.
pub(crate) fn audit_sequence(sequence: &[Chord]) -> Result<()> {
    for (index, chord) in sequence.iter().enumerate() {
        let modifiers = chord.modifiers;
        let reserved = match chord.key {
            Key::Enter
            | Key::Escape
            | Key::Tab
            | Key::Backspace
            | Key::Insert
            | Key::Delete
            | Key::Space
            | Key::Up
            | Key::Down
            | Key::Left
            | Key::Right
            | Key::Home
            | Key::End
            | Key::PgUp
            | Key::PgDn => true,
            Key::Char(ch) => {
                index == 0
                    && ((!modifiers.ctrl && !modifiers.alt)
                        || (modifiers.alt && ch.is_ascii_digit())
                        || (modifiers.ctrl
                            && !modifiers.alt
                            && ((!modifiers.shift
                                && (ch.is_ascii_digit() || "ACDEINOUVXYZ".contains(ch)))
                                || (modifiers.shift && matches!(ch, 'V' | 'Z')))))
            }
            Key::Function(2) => true,
            // Opens the actions of a selected suggestion or project folder.
            Key::Function(10) => modifiers.shift && !modifiers.ctrl && !modifiers.alt,
            _ => false,
        };
        if reserved {
            return Err(CoreError::InvalidChord {
                chord: display_sequence(sequence),
                reason: format!("`{chord}` is reserved for folder-picker input or navigation; choose a different shortcut"),
            });
        }
    }
    Ok(())
}

/// Compose only the picker layer. Explicit picker bindings replace that
/// action's default; unqualified masks remove lower-layer chords first.
pub(crate) fn compose_picker(user: &Keymap, _variant: KeymapVariant) -> Result<Keymap> {
    let explicit: HashSet<_> = user
        .picker_bindings()
        .map(|(_, binding)| binding.command.as_str())
        .collect();
    let mut bindings = HashMap::new();
    let defaults = quickthorn_api::FolderPickerBindings::default();
    for (chord, command) in [
        (defaults.copy_here, COPY_HERE),
        (defaults.move_here, MOVE_HERE),
        (defaults.pair_current_tabs, PAIR_CURRENT_TABS),
        (defaults.pair_swapped, PAIR_SWAPPED),
        (defaults.add_both_panes, ADD_BOTH_PANES),
        (defaults.undo_open, UNDO_OPEN),
        (defaults.show_target, SHOW_TARGET),
    ] {
        let Some(chord) = chord else { continue };
        let sequence = parse_chord_sequence(&chord)?;
        if !explicit.contains(command) && !user.masked().any(|mask| mask == sequence) {
            bindings.insert(
                sequence,
                Binding {
                    command: command.into(),
                    args: serde_json::Value::Null,
                },
            );
        }
    }
    for (sequence, binding) in user.picker_bindings() {
        audit_sequence(sequence)?;
        bindings.insert(sequence.to_vec(), binding.clone());
    }
    let sequences: Vec<_> = bindings.keys().collect();
    for (index, sequence) in sequences.iter().enumerate() {
        for other in &sequences[index + 1..] {
            if sequence.starts_with(other) || other.starts_with(sequence) {
                return Err(CoreError::InvalidChord {
                    chord: display_sequence(sequence),
                    reason: format!(
                        "folder-picker shortcut overlaps `{}`; choose a distinct shortcut or reset all keybindings",
                        display_sequence(other)
                    ),
                });
            }
        }
    }
    Ok(Keymap::from_bindings(bindings, HashSet::new()))
}

pub(crate) fn metadata(keymap: &Keymap) -> quickthorn_api::FolderPickerBindings {
    let binding = |id| {
        keymap
            .bindings()
            .find(|(_, binding)| binding.command == id)
            .map(|(sequence, _)| display_sequence(sequence))
    };
    quickthorn_api::FolderPickerBindings {
        copy_here: binding(COPY_HERE),
        move_here: binding(MOVE_HERE),
        pair_current_tabs: binding(PAIR_CURRENT_TABS),
        pair_swapped: binding(PAIR_SWAPPED),
        add_both_panes: binding(ADD_BOTH_PANES),
        undo_open: binding(UNDO_OPEN),
        show_target: binding(SHOW_TARGET),
        ..Default::default()
    }
}

pub(crate) fn apply_variant(
    bindings: &mut quickthorn_api::FolderPickerBindings,
    variant: KeymapVariant,
) {
    if variant == KeymapVariant::Terminal {
        bindings.new_tab = "Ctrl+N".into();
        bindings.other = "Ctrl+O".into();
        bindings.quick_key_modifier = "Ctrl".into();
    } else {
        let defaults = quickthorn_api::FolderPickerBindings::default();
        bindings.new_tab = defaults.new_tab;
        bindings.other = defaults.other;
        bindings.quick_key_modifier = defaults.quick_key_modifier;
    }
}
