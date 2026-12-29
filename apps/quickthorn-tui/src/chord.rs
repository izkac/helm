//! Map crossterm [`KeyEvent`]s into quickthorn-core [`Chord`]s.
//!
//! Transcription only — resolution lives in core's keymap.
//!
//! Terminal limit: Ctrl+Shift+Z (redo) arrives with Shift from the Windows
//! console and from terminals that report enhanced keys, but a legacy Unix
//! terminal sends the same byte as Ctrl+Z, so there it reaches undo. Ctrl+Y,
//! the other redo chord, is delivered by every terminal.

use crossterm::event::{KeyCode, KeyEvent, KeyEventState, KeyModifiers};
use quickthorn_core::{Chord, Key, Modifiers};

/// Translate `event` into a core chord, or `None` when it is not actionable.
pub fn chord_from_key(event: KeyEvent) -> Option<Chord> {
    if matches!(
        event.code,
        KeyCode::Null
            | KeyCode::CapsLock
            | KeyCode::NumLock
            | KeyCode::ScrollLock
            | KeyCode::PrintScreen
            | KeyCode::Pause
            | KeyCode::Menu
    ) {
        return None;
    }

    let key = match event.code {
        KeyCode::Esc if event.modifiers.is_empty() => Key::Escape,
        code => map_key(code, event.state)?,
    };
    let modifiers = map_modifiers(event.modifiers);

    if event.modifiers.contains(KeyModifiers::SHIFT) && shift_is_modifier(key) {
        Some(Chord {
            modifiers: Modifiers {
                ctrl: modifiers.ctrl,
                alt: modifiers.alt,
                shift: true,
                meta: modifiers.meta,
            },
            key,
        })
    } else {
        Some(Chord { modifiers, key })
    }
}

fn map_modifiers(bits: KeyModifiers) -> Modifiers {
    Modifiers {
        ctrl: bits.contains(KeyModifiers::CONTROL),
        alt: bits.contains(KeyModifiers::ALT),
        shift: false,
        // Only distinguish what the terminal protocol actually delivered.
        // Current startup does not request enhanced keyboard reporting, so
        // a real Meta shortcut may be unavailable in this terminal session.
        // Legacy terminal escape sequences commonly encode Meta as Alt;
        // those remain Alt rather than inventing a distinct Meta event.
        meta: bits.intersects(KeyModifiers::SUPER | KeyModifiers::META),
    }
}

fn shift_is_modifier(key: Key) -> bool {
    matches!(
        key,
        Key::Tab
            | Key::Enter
            | Key::Backspace
            | Key::Insert
            | Key::Delete
            | Key::PgUp
            | Key::PgDn
            | Key::Up
            | Key::Down
            | Key::Left
            | Key::Right
            | Key::Home
            | Key::End
            | Key::Function(_)
            | Key::NumAdd
            | Key::NumSub
            | Key::NumMul
            | Key::NumDiv
    ) || matches!(key, Key::Char(c) if c.is_ascii_uppercase())
}

fn map_key(code: KeyCode, state: KeyEventState) -> Option<Key> {
    if state.contains(KeyEventState::KEYPAD) {
        match code {
            KeyCode::Char('+') => return Some(Key::NumAdd),
            KeyCode::Char('-') => return Some(Key::NumSub),
            KeyCode::Char('*') => return Some(Key::NumMul),
            KeyCode::Char('/') => return Some(Key::NumDiv),
            _ => {}
        }
    }
    match code {
        KeyCode::Char(c) => Some(Key::Char(c.to_ascii_uppercase())),
        KeyCode::Enter => Some(Key::Enter),
        KeyCode::Backspace => Some(Key::Backspace),
        KeyCode::Tab => Some(Key::Tab),
        KeyCode::Insert => Some(Key::Insert),
        KeyCode::Delete => Some(Key::Delete),
        KeyCode::Home => Some(Key::Home),
        KeyCode::End => Some(Key::End),
        KeyCode::PageUp => Some(Key::PgUp),
        KeyCode::PageDown => Some(Key::PgDn),
        KeyCode::Up => Some(Key::Up),
        KeyCode::Down => Some(Key::Down),
        KeyCode::Left => Some(Key::Left),
        KeyCode::Right => Some(Key::Right),
        KeyCode::F(n) if (1..=12).contains(&n) => Some(Key::Function(n)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn distinguished_terminal_meta_is_not_alt_or_an_unmodified_key() {
        for modifier in [KeyModifiers::META, KeyModifiers::SUPER] {
            let chord = chord_from_key(KeyEvent::new(KeyCode::Char('h'), modifier)).expect("chord");
            assert_eq!(chord.to_string(), "Meta+H");
        }
        let alt =
            chord_from_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::ALT)).expect("Alt");
        assert_eq!(alt.to_string(), "Alt+H");
        let combined = chord_from_key(KeyEvent::new(
            KeyCode::Char('H'),
            KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT | KeyModifiers::SUPER,
        ))
        .expect("combined modifiers");
        assert_eq!(combined.to_string(), "Ctrl+Alt+Shift+Meta+H");
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent {
            code,
            modifiers,
            kind: crossterm::event::KeyEventKind::Press,
            state: crossterm::event::KeyEventState::NONE,
        }
    }

    #[test]
    fn maps_arrow_down() {
        let chord = chord_from_key(key(KeyCode::Down, KeyModifiers::NONE)).expect("chord");
        assert_eq!(chord.key, Key::Down);
    }

    #[test]
    fn maps_tab_to_panel_switch_chord() {
        let chord = chord_from_key(key(KeyCode::Tab, KeyModifiers::NONE)).expect("chord");
        let expected = Chord::from_str("Tab").expect("parse");
        assert_eq!(chord, expected);
    }

    #[test]
    fn ctrl_z_key_event_reaches_core_global_undo_resolution() {
        let chord = chord_from_key(key(KeyCode::Char('z'), KeyModifiers::CONTROL))
            .expect("Ctrl+Z must translate to a core chord");
        let keymap =
            quickthorn_core::default_keymap_with_terminal().expect("terminal keymap loads");

        assert_eq!(
            keymap.resolver().feed(chord),
            quickthorn_core::Resolution::Command {
                id: "file.undo".into(),
                args: serde_json::Value::Null,
            }
        );
    }

    #[test]
    fn unknown_key_is_ignored() {
        assert!(chord_from_key(key(KeyCode::Null, KeyModifiers::NONE)).is_none());
    }
}
