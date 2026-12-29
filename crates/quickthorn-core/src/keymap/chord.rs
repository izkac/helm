//! Chord parsing and display (Task 4.2): turns a string like `"Ctrl+PgUp"`
//! into a [`Chord`] and back, plus multi-chord *sequences* (`Task 4.3`'s
//! prefix bindings) written as comma-separated chords (`"Ctrl+K, Ctrl+S"`).
//!
//! This is the **only** chord parser in the crate — [`super::catalog`]'s
//! `default_binding` strings and the TOML keymap loader's `chord` fields
//! both go through [`Chord::from_str`], deliberately, so there is exactly
//! one grammar to keep in sync with `docs/ARCHITECTURE.md` §7.
//!
//! # Grammar
//! `[Ctrl+][Alt+][Shift+][Meta+]<key>`, where `<key>` is one of the named keys
//! below or a single character (letter, digit, or symbol — normalized to
//! uppercase, so `Ctrl+a` and `Ctrl+A` are the same chord). Modifier and
//! key names are matched case-insensitively; [`Chord`]'s `Display` always
//! renders the canonical form (`Ctrl`, `Alt`, `Shift`, then `Meta`, key
//! names title-cased), so `ctrl+tab` and `Ctrl+Tab` parse to the same value
//! and both display as `Ctrl+Tab`.
//!
//! Named keys: `Tab`, `Enter`, `Backspace`, `Insert`, `Space`, `Delete`,
//! `PgUp`, `PgDn`, `Up`, `Down`, `Left`, `Right`, `Home`, `End`, `F1`–`F12`,
//! and the numeric pad `Num +` / `Num -` / `Num *` (the literal space is
//! part of the key name, not a modifier separator — see [`parse_key`]).
//! The comma key is spelled `Comma` (`Ctrl+Comma` opens Settings): a literal
//! `,` would be read as the sequence separator below.
//! Unmodified `Escape` (or `Esc`) can also be bound.
//!
//! A chord *sequence* (for multi-key prefix bindings, Task 4.3) is one or
//! more chords separated by commas: `"Ctrl+K, Ctrl+S"`. Comma, not space,
//! because `Num +`/`Num -`/`Num *` already contain a literal space.

use std::fmt;
use std::str::FromStr;

use crate::error::{CoreError, Result};

/// The modifier keys held down for a [`Chord`]. Order is not significant
/// for equality — only for [`Chord`]'s canonical `Display` order (Ctrl,
/// then Alt, then Shift, then Meta).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modifiers {
    /// `Ctrl` held.
    pub ctrl: bool,
    /// `Alt` held.
    pub alt: bool,
    /// `Shift` held.
    pub shift: bool,
    /// `Meta`/`Command`/`Super` held (distinct from Alt).
    pub meta: bool,
}

/// A single named or character key, independent of modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// A single printable character, normalized to uppercase ASCII where
    /// applicable (e.g. `Char('A')`, `Char('\\')`).
    Char(char),
    /// `F1`–`F12`.
    Function(u8),
    /// `Tab`.
    Tab,
    /// `Enter`.
    Enter,
    /// `Escape`.
    Escape,
    /// `Backspace`.
    Backspace,
    /// `Insert`.
    Insert,
    /// `Space`.
    Space,
    /// `Delete`.
    Delete,
    /// `PgUp`.
    PgUp,
    /// `PgDn`.
    PgDn,
    /// `Up`.
    Up,
    /// `Down`.
    Down,
    /// `Left`.
    Left,
    /// `Right`.
    Right,
    /// `Home` (group 5 follow-up: `cursor.first`).
    Home,
    /// `End` (group 5 follow-up: `cursor.last`).
    End,
    /// Numeric pad `+` (select by pattern in the TC default map).
    NumAdd,
    /// Numeric pad `-` (deselect by pattern in the TC default map).
    NumSub,
    /// Numeric pad `*` (invert selection in the TC default map).
    NumMul,
    /// Numeric pad `/` (restore previous selection in the TC default map).
    NumDiv,
}

/// One key event: modifiers plus a key. The unit [`super::loader`] and
/// [`super::resolve`] both operate on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    /// Held modifiers.
    pub modifiers: Modifiers,
    /// The key itself.
    pub key: Key,
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // The sequence separator cannot name a key, so `,` displays
            // under its name and round-trips through `parse_chord_sequence`.
            Key::Char(',') => write!(f, "Comma"),
            // `=` displays under its named form (`Ctrl+Equal`) so default
            // bindings and palette labels stay consistent and round-trip.
            Key::Char('=') => write!(f, "Equal"),
            Key::Char(c) => write!(f, "{c}"),
            Key::Function(n) => write!(f, "F{n}"),
            Key::Tab => write!(f, "Tab"),
            Key::Enter => write!(f, "Enter"),
            Key::Escape => write!(f, "Escape"),
            Key::Backspace => write!(f, "Backspace"),
            Key::Insert => write!(f, "Insert"),
            Key::Space => write!(f, "Space"),
            Key::Delete => write!(f, "Delete"),
            Key::PgUp => write!(f, "PgUp"),
            Key::PgDn => write!(f, "PgDn"),
            Key::Up => write!(f, "Up"),
            Key::Down => write!(f, "Down"),
            Key::Left => write!(f, "Left"),
            Key::Right => write!(f, "Right"),
            Key::Home => write!(f, "Home"),
            Key::End => write!(f, "End"),
            Key::NumAdd => write!(f, "Num +"),
            Key::NumSub => write!(f, "Num -"),
            Key::NumMul => write!(f, "Num *"),
            Key::NumDiv => write!(f, "Num /"),
        }
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.modifiers.ctrl {
            write!(f, "Ctrl+")?;
        }
        if self.modifiers.alt {
            write!(f, "Alt+")?;
        }
        if self.modifiers.shift {
            write!(f, "Shift+")?;
        }
        if self.modifiers.meta {
            write!(f, "Meta+")?;
        }
        write!(f, "{}", self.key)
    }
}

/// Case-insensitive prefix strip: `Some(rest)` if `s` starts with `prefix`
/// ignoring ASCII case, else `None`. `rest` keeps `s`'s original casing.
fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

/// `"F1"`.."F12"` (case-insensitive) -> the function number.
fn parse_function_key(lower: &str) -> Option<u8> {
    let digits = lower.strip_prefix('f')?;
    let n: u8 = digits.parse().ok()?;
    (1..=12).contains(&n).then_some(n)
}

/// Parse everything after modifiers have been stripped: a named key, an
/// `F1`-`F12`, or a single character.
fn parse_key(rest: &str) -> Option<Key> {
    let lower = rest.to_ascii_lowercase();
    let key = match lower.as_str() {
        "tab" => Key::Tab,
        "enter" => Key::Enter,
        "escape" | "esc" => Key::Escape,
        "backspace" => Key::Backspace,
        "insert" => Key::Insert,
        "space" => Key::Space,
        "delete" => Key::Delete,
        "pgup" => Key::PgUp,
        "pgdn" => Key::PgDn,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "num +" => Key::NumAdd,
        "num -" => Key::NumSub,
        "num *" => Key::NumMul,
        "num /" => Key::NumDiv,
        "comma" => Key::Char(','),
        "equal" => Key::Char('='),
        _ => {
            if let Some(n) = parse_function_key(&lower) {
                Key::Function(n)
            } else {
                let mut chars = rest.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => Key::Char(c.to_ascii_uppercase()),
                    _ => return None,
                }
            }
        }
    };
    Some(key)
}

impl FromStr for Chord {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidChord {
                chord: s.to_string(),
                reason: "empty chord".to_string(),
            });
        }

        let mut modifiers = Modifiers::default();
        let mut rest = trimmed;
        loop {
            if let Some(r) = strip_prefix_ci(rest, "ctrl+") {
                modifiers.ctrl = true;
                rest = r;
            } else if let Some(r) = strip_prefix_ci(rest, "control+") {
                modifiers.ctrl = true;
                rest = r;
            } else if let Some(r) = strip_prefix_ci(rest, "alt+") {
                modifiers.alt = true;
                rest = r;
            } else if let Some(r) = strip_prefix_ci(rest, "shift+") {
                modifiers.shift = true;
                rest = r;
            } else if let Some(r) = strip_prefix_ci(rest, "meta+")
                .or_else(|| strip_prefix_ci(rest, "cmd+"))
                .or_else(|| strip_prefix_ci(rest, "command+"))
            {
                modifiers.meta = true;
                rest = r;
            } else {
                break;
            }
        }

        if rest.is_empty() {
            return Err(CoreError::InvalidChord {
                chord: s.to_string(),
                reason: "missing key after modifiers".to_string(),
            });
        }

        let key = parse_key(rest).ok_or_else(|| CoreError::InvalidChord {
            chord: s.to_string(),
            reason: format!("unrecognized key name `{rest}`"),
        })?;
        if key == Key::Escape && modifiers != Modifiers::default() {
            return Err(CoreError::InvalidChord {
                chord: s.to_string(),
                reason: "Escape does not support modifiers".to_string(),
            });
        }

        Ok(Chord { modifiers, key })
    }
}

/// Parse a comma-separated chord sequence (Task 4.3's multi-key prefix
/// bindings): `"Ctrl+K, Ctrl+S"` -> two chords. A single chord with no
/// comma is a length-1 sequence.
pub(crate) fn parse_chord_sequence(s: &str) -> Result<Vec<Chord>> {
    if s.trim().is_empty() {
        return Err(CoreError::InvalidChord {
            chord: s.to_string(),
            reason: "empty chord sequence".to_string(),
        });
    }
    s.split(',').map(|part| part.trim().parse()).collect()
}

/// Render a chord sequence back to its canonical display form, joined the
/// same way [`parse_chord_sequence`] splits (`", "`).
///
/// Was test-only (the round-trip test below, and the Task 4.6 snapshot
/// renderer in `default.rs`) until Task 2.1: `super::user::UserKeymapStore`
/// now uses it at save time to render a chord sequence back into
/// `[[binding]]`/`[[unbind]]` TOML.
pub(crate) fn display_sequence(seq: &[Chord]) -> String {
    seq.iter()
        .map(Chord::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UX-29: `Ctrl+Comma` names the comma key without colliding with the
    /// sequence separator, displays canonically, and round-trips as a
    /// one-chord sequence.
    #[test]
    fn comma_key_is_named_and_round_trips_through_a_sequence() {
        let chord: Chord = "ctrl+comma".parse().expect("Ctrl+Comma should parse");
        assert_eq!(chord.key, Key::Char(','));
        assert!(chord.modifiers.ctrl);
        assert_eq!(chord.to_string(), "Ctrl+Comma");
        let seq = parse_chord_sequence(&display_sequence(&[chord])).expect("round trip");
        assert_eq!(seq, vec![chord]);
        // A raw comma is still the separator, never a key.
        assert!(parse_chord_sequence("Ctrl+,").is_err());
    }

    #[test]
    fn parses_simple_named_key() {
        let chord: Chord = "Tab".parse().expect("Tab should parse");
        assert_eq!(
            chord,
            Chord {
                modifiers: Modifiers::default(),
                key: Key::Tab
            }
        );
    }

    #[test]
    fn parses_modified_named_key() {
        let chord: Chord = "Ctrl+PgUp".parse().expect("Ctrl+PgUp should parse");
        assert_eq!(
            chord,
            Chord {
                modifiers: Modifiers {
                    ctrl: true,
                    alt: false,
                    shift: false,
                    meta: false
                },
                key: Key::PgUp,
            }
        );
    }

    #[test]
    fn parses_multiple_modifiers_in_any_order() {
        let chord: Chord = "Ctrl+Shift+C".parse().expect("Ctrl+Shift+C should parse");
        assert_eq!(
            chord,
            Chord {
                modifiers: Modifiers {
                    ctrl: true,
                    alt: false,
                    shift: true,
                    meta: false
                },
                key: Key::Char('C'),
            }
        );
    }

    #[test]
    fn parses_backslash_key() {
        let chord: Chord = "Ctrl+\\".parse().expect("Ctrl+\\ should parse");
        assert_eq!(chord.key, Key::Char('\\'));
    }

    #[test]
    fn parses_function_keys_one_through_twelve() {
        for n in 1..=12u8 {
            let text = format!("F{n}");
            let chord: Chord = text
                .parse()
                .unwrap_or_else(|_| panic!("{text} should parse"));
            assert_eq!(chord.key, Key::Function(n));
        }
    }

    #[test]
    fn f13_is_not_a_recognized_function_key() {
        let err = "F13".parse::<Chord>().expect_err("F13 must not parse");
        assert!(matches!(err, CoreError::InvalidChord { .. }));
    }

    #[test]
    fn parses_numeric_pad_keys() {
        assert_eq!("Num +".parse::<Chord>().expect("parse").key, Key::NumAdd);
        assert_eq!("Num -".parse::<Chord>().expect("parse").key, Key::NumSub);
        assert_eq!("Num *".parse::<Chord>().expect("parse").key, Key::NumMul);
    }

    /// Group 5 follow-up: `Home`/`End` (needed for `cursor.first`/
    /// `cursor.last`) weren't recognized at all — added alongside the
    /// other named navigation keys (`PgUp`/`PgDn`/`Up`/`Down`).
    #[test]
    fn parses_home_and_end_keys() {
        assert_eq!("Home".parse::<Chord>().expect("parse").key, Key::Home);
        assert_eq!("End".parse::<Chord>().expect("parse").key, Key::End);
        assert_eq!("home".parse::<Chord>().expect("parse").key, Key::Home);
    }

    #[test]
    fn case_and_modifier_input_variations_normalize_to_the_same_chord() {
        let canonical: Chord = "Ctrl+Tab".parse().expect("parse");
        let lower: Chord = "ctrl+tab".parse().expect("parse");
        let mixed: Chord = "CTRL+TAB".parse().expect("parse");
        assert_eq!(canonical, lower);
        assert_eq!(canonical, mixed);
    }

    #[test]
    fn display_renders_canonical_modifier_order() {
        let chord: Chord = "shift+ctrl+alt+f5".parse().expect("parse");
        assert_eq!(chord.to_string(), "Ctrl+Alt+Shift+F5");
    }

    #[test]
    fn empty_chord_is_rejected_with_actionable_error() {
        let err = ""
            .parse::<Chord>()
            .expect_err("empty chord must be rejected");
        match err {
            CoreError::InvalidChord { chord, reason } => {
                assert_eq!(chord, "");
                assert!(!reason.is_empty());
            }
            other => panic!("expected InvalidChord, got {other:?}"),
        }
    }

    #[test]
    fn modifiers_with_no_key_are_rejected() {
        let err = "Ctrl+"
            .parse::<Chord>()
            .expect_err("Ctrl+ with no key must be rejected");
        assert!(matches!(err, CoreError::InvalidChord { .. }));
    }

    #[test]
    fn unrecognized_key_name_is_rejected_naming_the_chord() {
        let err = "Ctrl+Bogus".parse::<Chord>().expect_err("must be rejected");
        match err {
            CoreError::InvalidChord { chord, reason } => {
                assert_eq!(chord, "Ctrl+Bogus");
                assert!(
                    reason.contains("Bogus"),
                    "reason should mention the offending key: {reason}"
                );
            }
            other => panic!("expected InvalidChord, got {other:?}"),
        }
    }

    #[test]
    fn parse_chord_sequence_splits_on_commas() {
        let seq = parse_chord_sequence("Ctrl+K, Ctrl+S").expect("sequence should parse");
        assert_eq!(seq.len(), 2);
        assert_eq!(seq[0].key, Key::Char('K'));
        assert_eq!(seq[1].key, Key::Char('S'));
    }

    #[test]
    fn parse_chord_sequence_single_chord_is_length_one() {
        let seq = parse_chord_sequence("Ctrl+PgUp").expect("sequence should parse");
        assert_eq!(seq.len(), 1);
    }

    #[test]
    fn display_sequence_round_trips_through_parse_chord_sequence() {
        let seq = parse_chord_sequence("Ctrl+K, Ctrl+S").expect("parse");
        let rendered = display_sequence(&seq);
        assert_eq!(rendered, "Ctrl+K, Ctrl+S");
        let reparsed = parse_chord_sequence(&rendered).expect("reparse");
        assert_eq!(reparsed, seq);
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        fn arb_key() -> impl Strategy<Value = Key> {
            prop_oneof![
                Just(Key::Tab),
                Just(Key::Enter),
                Just(Key::Backspace),
                Just(Key::Insert),
                Just(Key::Space),
                Just(Key::Delete),
                Just(Key::PgUp),
                Just(Key::PgDn),
                Just(Key::Up),
                Just(Key::Down),
                Just(Key::Left),
                Just(Key::Right),
                Just(Key::Home),
                Just(Key::End),
                Just(Key::NumAdd),
                Just(Key::NumSub),
                Just(Key::NumMul),
                Just(Key::NumDiv),
                Just(Key::Char('=')),
                (1u8..=12).prop_map(Key::Function),
                (b'A'..=b'Z').prop_map(|b| Key::Char(b as char)),
                (b'0'..=b'9').prop_map(|b| Key::Char(b as char)),
                Just(Key::Char('\\')),
            ]
        }

        fn arb_modifiers() -> impl Strategy<Value = Modifiers> {
            (any::<bool>(), any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
                |(ctrl, alt, shift, meta)| Modifiers {
                    ctrl,
                    alt,
                    shift,
                    meta,
                },
            )
        }

        proptest! {
            /// Task 4.2: `parse(display(chord)) == chord` for generated chords.
            #[test]
            fn parse_display_round_trips(modifiers in arb_modifiers(), key in arb_key()) {
                let chord = Chord { modifiers, key };
                let displayed = chord.to_string();
                let reparsed: Chord = displayed.parse().expect("canonical display must reparse");
                prop_assert_eq!(reparsed, chord);
            }
        }
    }
}
