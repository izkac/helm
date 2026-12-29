//! TOML keymap loading (Task 4.1): binds chord strings to registered
//! command ids, with optional per-binding arguments. Keymap data MUST NOT
//! contain behavior — only bindings — so malformed data fails loading with
//! a typed, actionable [`CoreError`] rather than being silently ignored.
//!
//! # Schema
//! ```toml
//! [[binding]]
//! chord = "Ctrl+PgUp"
//! command = "nav.parent"
//!
//! [[binding]]
//! chord = "Alt+F1"
//! command = "panel.drive_menu"
//! args = { pane = "left" }
//! ```
//! `chord` is parsed by [`super::chord::parse_chord_sequence`] — the same
//! parser used everywhere else in this crate (module docs, `chord.rs`).
//! `args` is optional; when absent, the binding resolves with
//! `args: Value::Null` (the shape [`super::args::NoArgs`] deserializes
//! from). `args` is passed through opaquely — the loader validates that
//! `command` names a registered id, not that `args` fits that command's
//! argument schema; that validation happens at dispatch time
//! (`Registry::dispatch`), same as any other caller-supplied arguments.
//!
//! # Unbinding (Task 2.4)
//! A document may also carry `[[unbind]]` entries, each naming only a
//! `chord` (no `command` — there is nothing to validate against the
//! registry, and no reserved sentinel command to pollute it with):
//! ```toml
//! [[unbind]]
//! chord = "Ctrl+H"
//! ```
//! An unbound chord is recorded as [`super::resolve::Keymap::masked`], not
//! as a binding — [`super::resolve::Keymap::layered`] removes it from
//! `base` rather than the loader trying to represent "bound to nothing" as
//! a `Binding` value. `default.toml`/`terminal.toml` have no `[[unbind]]`
//! entries and keep loading exactly as before (`#[serde(default)]` makes
//! the section optional).
//!
//! ## Precedence: within the global scope, an unbind wins
//! A document may name the same chord in both sections — most easily by a
//! user who rebinds a chord and later unbinds it, since each command edits
//! its own section. That conflict is **normalized here, at load**: the
//! chord stays in [`masked`](super::resolve::Keymap::masked) and its
//! `[[binding]]` is dropped, so the two sets can never disagree downstream
//! and the document round-trips through
//! [`super::user::UserKeymapStore`] without the ambiguity coming back.
//!
//! The alternative rules were considered and rejected. Letting the binding
//! win is what the code did before this rule existed, and it is silent:
//! [`super::resolve::Keymap::layered`] removes masks first and then inserts
//! bindings, so the unbind became a no-op with nothing to tell the user.
//! Refusing the document as a typed error makes the *later* of the user's
//! two intents fail on a file the app itself wrote, and — because a keymap
//! that fails to load costs the user every other override in the file — it
//! turns a two-line conflict into a total loss of customization. "Unbind
//! wins" instead honors the user's later intent and fails safe: a chord
//! that does nothing is obvious and one edit away from repair, whereas a
//! chord that still fires a command the user explicitly disabled is the
//! failure that acts on files.
//!
//! Picker scope is derived from `folders.copy_here` / `folders.move_here`.
//! The same chord may have one global row and one picker row. A shared
//! unbind removes shipped/lower-layer picker bindings, then explicit picker
//! rows layer above it. Retaining that row alongside a mask preserves a
//! global unbind when a picker action is rebound onto the same chord.
//! `scope = "tree"` on a binding limits it to folder tree focus.
//! A shared unbind also removes lower-layer tree bindings for the chord.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::Value;

use super::chord::parse_chord_sequence;
use super::resolve::{Binding, Keymap};
use crate::command::CommandMeta;
use crate::error::{CoreError, Result};

#[derive(Debug, Deserialize)]
struct RawKeymapDoc {
    #[serde(default)]
    binding: Vec<RawBinding>,
    /// Task 2.4: chords explicitly bound to nothing — see the module docs'
    /// "Unbinding" section. Absent in `default.toml`/`terminal.toml`.
    #[serde(default)]
    unbind: Vec<RawUnbind>,
}

#[derive(Debug, Deserialize)]
struct RawBinding {
    chord: String,
    command: String,
    #[serde(default)]
    scope: BindingScope,
    #[serde(default)]
    args: Option<toml::Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BindingScope {
    #[default]
    Pane,
    Tree,
}

#[derive(Debug, Deserialize)]
struct RawUnbind {
    chord: String,
}

/// Parse and validate a TOML keymap document against `commands` (typically
/// [`crate::phase2a_commands`]'s catalog, or any other set of registered
/// [`CommandMeta`]): every binding's chord must parse and every binding's
/// command id must be present in `commands`.
///
/// # Errors
/// - [`CoreError::KeymapSyntax`] if `source` isn't valid TOML for this
///   schema (keymap spec: malformed keymap data fails loading).
/// - [`CoreError::KeymapChord`] if a binding's `chord` field doesn't parse
///   (keymap spec: "an unparseable chord fails loading, identifying the
///   chord and its location").
/// - [`CoreError::KeymapUnknownCommand`] if a binding's `command` field
///   isn't in `commands` (keymap spec: "a binding naming an unregistered
///   command id fails loading, naming the offending binding").
pub fn load(source: &str, commands: &[CommandMeta]) -> Result<Keymap> {
    let doc: RawKeymapDoc =
        toml::from_str(source).map_err(|e| CoreError::KeymapSyntax(e.to_string()))?;
    let known: HashSet<&str> = commands.iter().map(|m| m.id.as_str()).collect();

    let mut bindings = HashMap::with_capacity(doc.binding.len());
    let mut picker_bindings = HashMap::new();
    let mut tree_bindings = HashMap::new();
    for (index, raw) in doc.binding.into_iter().enumerate() {
        let position = index + 1;

        let sequence = parse_chord_sequence(&raw.chord).map_err(|e| {
            let reason = match e {
                CoreError::InvalidChord { reason, .. } => reason,
                other => other.to_string(),
            };
            CoreError::KeymapChord {
                binding: position,
                chord: raw.chord.clone(),
                reason,
            }
        })?;

        let picker = super::picker::is_picker_action(&raw.command);
        if picker && matches!(raw.scope, BindingScope::Tree) {
            return Err(CoreError::KeymapSyntax(format!(
                "binding #{position} (chord `{}`): picker commands cannot use tree scope",
                raw.chord
            )));
        }
        if !picker && !known.contains(raw.command.as_str()) {
            return Err(CoreError::KeymapUnknownCommand {
                binding: position,
                chord: raw.chord.clone(),
                command: raw.command,
            });
        }

        // `args` stays OPAQUE here, deliberately — including the case of a
        // hand-written binding that names an args-taking command and
        // supplies none.
        //
        // `Command::RebindKey` refuses exactly that combination at rebind
        // time (group-3 review, REJECT 2), and the question of whether this
        // loader should refuse it too was weighed and answered NO:
        //
        // - Nothing here can tell the difference. Deciding "does `null` fit
        //   this command?" means deserializing into the concrete argument
        //   type, which only a `Registry` with an attached handler knows
        //   (see `command::registry`'s module docs, and
        //   `Registry::validate_args`). This function is handed a
        //   `&[CommandMeta]` — schemas, no types — and `keymap::compose`
        //   builds the whole layer stack at startup without a registry
        //   anywhere in reach.
        // - It would reject data Quickthorn itself ships. The shipped
        //   `default.toml` binds `PgUp`/`PgDn` to
        //   `cursor.page_up`/`cursor.page_down` with no `args`, and
        //   `PageArgs` does not deserialize from `null` — so a loader-level
        //   rule would fail the shipped map (a real defect in those two
        //   bindings, but one to fix in the map, not by refusing to load).
        // - The blast radius is wrong. A refusal here drops the user's
        //   ENTIRE override layer (this module's "a bad config file must
        //   not brick the app" contract turns the error into a skipped
        //   layer), whereas the dispatch-time refusal costs one rebind and
        //   can say why. A binding that mis-fires still fails loudly and
        //   typed at the keypress, naming the command.
        let args = match raw.args {
            Some(toml_value) => serde_json::to_value(toml_value).map_err(|e| {
                CoreError::KeymapSyntax(format!(
                    "binding #{position} (chord `{}`): args could not convert to JSON: {e}",
                    raw.chord
                ))
            })?,
            None => Value::Null,
        };

        if picker {
            super::picker::audit_sequence(&sequence)?;
            picker_bindings.retain(|_, binding: &mut Binding| binding.command != raw.command);
        }
        let target = if picker {
            &mut picker_bindings
        } else if matches!(raw.scope, BindingScope::Tree) {
            &mut tree_bindings
        } else {
            &mut bindings
        };
        target.insert(
            sequence,
            Binding {
                command: raw.command,
                args,
            },
        );
    }

    let mut masked = HashSet::with_capacity(doc.unbind.len());
    for (index, raw) in doc.unbind.into_iter().enumerate() {
        let position = index + 1;
        let sequence = parse_chord_sequence(&raw.chord).map_err(|e| {
            let reason = match e {
                CoreError::InvalidChord { reason, .. } => reason,
                other => other.to_string(),
            };
            CoreError::KeymapChord {
                binding: position,
                chord: raw.chord.clone(),
                reason,
            }
        })?;
        masked.insert(sequence);
    }

    // Precedence, normalized here rather than left to `layered` (see the
    // module docs' "within one document, an unbind wins"): `layered`
    // removes masks before it inserts bindings, so a chord left in both
    // sets would silently resolve to the binding and the unbind would do
    // nothing at all.
    for sequence in &masked {
        bindings.remove(sequence);
    }

    let keymap = Keymap::from_bindings(bindings, masked)
        .with_picker_bindings(picker_bindings)
        .with_tree_bindings(tree_bindings);
    // A malformed scoped layer follows the same skipped-layer policy as any
    // other invalid user document. Global binding/mask precedence is unchanged.
    super::picker::compose_picker(&keymap, super::KeymapVariant::Base)?;
    Ok(keymap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{Category, CommandId, NoArgs};

    fn test_commands() -> Vec<CommandMeta> {
        vec![
            CommandMeta::new::<NoArgs>(
                CommandId::new("nav.parent"),
                "Go to Parent Directory",
                Category::Navigation,
                Some("Backspace"),
            ),
            CommandMeta::new::<NoArgs>(
                CommandId::new("nav.enter"),
                "Enter Directory",
                Category::Navigation,
                Some("Enter"),
            ),
        ]
    }

    #[test]
    fn binding_resolves_to_its_command() {
        let toml = r#"
            [[binding]]
            chord = "Ctrl+PgUp"
            command = "nav.parent"
        "#;
        let keymap = load(toml, &test_commands()).expect("well-formed keymap must load");
        let mut resolver = keymap.resolver();
        let resolution = resolver.feed("Ctrl+PgUp".parse().expect("chord parses"));
        assert_eq!(
            resolution,
            crate::keymap::Resolution::Command {
                id: "nav.parent".to_string(),
                args: Value::Null,
            }
        );
    }

    #[test]
    fn binding_with_args_carries_them_through_to_resolution() {
        let toml = r#"
            [[binding]]
            chord = "Alt+F1"
            command = "nav.parent"
            args = { pane = "left" }
        "#;
        let keymap = load(toml, &test_commands()).expect("well-formed keymap must load");
        let mut resolver = keymap.resolver();
        let resolution = resolver.feed("Alt+F1".parse().expect("chord parses"));
        assert_eq!(
            resolution,
            crate::keymap::Resolution::Command {
                id: "nav.parent".to_string(),
                args: serde_json::json!({"pane": "left"}),
            }
        );
    }

    #[test]
    fn unparseable_chord_fails_loading_identifying_chord_and_location() {
        let toml = r#"
            [[binding]]
            chord = "Ctrl+Bogus"
            command = "nav.parent"
        "#;
        let err = load(toml, &test_commands()).expect_err("malformed chord must fail loading");
        match err {
            CoreError::KeymapChord { binding, chord, .. } => {
                assert_eq!(binding, 1, "must identify the binding's location");
                assert_eq!(chord, "Ctrl+Bogus", "must identify the offending chord");
            }
            other => panic!("expected CoreError::KeymapChord, got {other:?}"),
        }
    }

    #[test]
    fn binding_to_unregistered_command_fails_loading_naming_the_binding() {
        let toml = r#"
            [[binding]]
            chord = "Ctrl+PgUp"
            command = "nav.does_not_exist"
        "#;
        let err = load(toml, &test_commands())
            .expect_err("binding to an unregistered command must fail loading");
        match err {
            CoreError::KeymapUnknownCommand {
                binding,
                chord,
                command,
            } => {
                assert_eq!(binding, 1);
                assert_eq!(chord, "Ctrl+PgUp");
                assert_eq!(command, "nav.does_not_exist");
            }
            other => panic!("expected CoreError::KeymapUnknownCommand, got {other:?}"),
        }
    }

    #[test]
    fn malformed_toml_syntax_fails_loading() {
        let not_toml = "this is not [ valid toml";
        let err = load(not_toml, &test_commands()).expect_err("malformed TOML must fail loading");
        assert!(matches!(err, CoreError::KeymapSyntax(_)));
    }

    #[test]
    fn empty_document_loads_an_empty_keymap() {
        let keymap = load("", &test_commands()).expect("empty document is valid, just empty");
        assert!(keymap.is_empty());
    }

    /// Task 2.4: an `[[unbind]]` entry is recorded as a masked chord, not
    /// as a binding — the loader's schema has no way to represent "bound
    /// to nothing" as a `Binding` value.
    #[test]
    fn unbind_entry_is_recorded_as_a_masked_chord_not_a_binding() {
        let toml = r#"
            [[unbind]]
            chord = "Ctrl+PgUp"
        "#;
        let keymap = load(toml, &test_commands()).expect("well-formed unbind must load");
        assert_eq!(
            keymap.bindings().count(),
            0,
            "an unbind entry must not create a binding"
        );
        let expected = parse_chord_sequence("Ctrl+PgUp").expect("test chord parses");
        let masked: Vec<Vec<crate::keymap::Chord>> = keymap.masked().map(<[_]>::to_vec).collect();
        assert_eq!(masked, vec![expected]);
    }

    #[test]
    fn unparseable_chord_in_unbind_entry_fails_loading_identifying_it() {
        let toml = r#"
            [[unbind]]
            chord = "Ctrl+Bogus"
        "#;
        let err =
            load(toml, &test_commands()).expect_err("malformed unbind chord must fail loading");
        match err {
            CoreError::KeymapChord { chord, .. } => assert_eq!(chord, "Ctrl+Bogus"),
            other => panic!("expected CoreError::KeymapChord, got {other:?}"),
        }
    }

    /// Precedence within ONE document (review finding (i)): a chord named
    /// by both `[[binding]]` and `[[unbind]]` resolves as UNBOUND — the
    /// unbind wins and the binding is dropped at load, so the two sets can
    /// never disagree downstream.
    ///
    /// Discriminating fixture: the base binds the chord to a DIFFERENT
    /// command than the document's own `[[binding]]`, so all three
    /// candidate rules produce different observable answers — `nav.parent`
    /// if the binding won, `nav.enter` if the conflict were dropped
    /// entirely and the base showed through, `Unbound` only if the unbind
    /// won.
    #[test]
    fn a_chord_both_bound_and_unbound_in_one_document_resolves_unbound() {
        let toml = r#"
            [[binding]]
            chord = "Ctrl+Z"
            command = "nav.parent"

            [[unbind]]
            chord = "Ctrl+Z"
        "#;
        let doc = load(toml, &test_commands()).expect("a conflict is normalized, not an error");
        assert_eq!(
            doc.bindings().count(),
            0,
            "the unbound chord's binding must be dropped at load, not left for `layered` to \
             silently overwrite the mask with"
        );
        assert_eq!(
            doc.masked().count(),
            1,
            "the mask must survive the conflict"
        );

        let base = load(
            r#"
            [[binding]]
            chord = "Ctrl+Z"
            command = "nav.enter"
            "#,
            &test_commands(),
        )
        .expect("base loads");
        let layered = Keymap::layered(&base, &doc);
        let mut resolver = layered.resolver();
        assert_eq!(
            resolver.feed("Ctrl+Z".parse().expect("chord parses")),
            crate::keymap::Resolution::Unbound,
            "an unbind must win over a binding for the same chord in the same document"
        );
    }

    /// The conflict rule must be scoped to the exact chord SEQUENCE, not to
    /// its first chord: unbinding `Ctrl+Z` must not drop a separate
    /// `Ctrl+Z, Ctrl+Q` binding in the same document.
    #[test]
    fn unbinding_a_chord_does_not_drop_a_longer_sequence_that_starts_with_it() {
        let toml = r#"
            [[binding]]
            chord = "Ctrl+Z, Ctrl+Q"
            command = "nav.parent"

            [[unbind]]
            chord = "Ctrl+Z"
        "#;
        let doc = load(toml, &test_commands()).expect("load");
        assert_eq!(
            doc.bindings().count(),
            1,
            "only the exact masked sequence is dropped"
        );
    }

    #[test]
    fn second_binding_error_reports_its_own_position() {
        let toml = r#"
            [[binding]]
            chord = "Backspace"
            command = "nav.parent"

            [[binding]]
            chord = "Enter"
            command = "nav.no_such_command"
        "#;
        let err = load(toml, &test_commands()).expect_err("second binding must fail loading");
        match err {
            CoreError::KeymapUnknownCommand { binding, .. } => assert_eq!(binding, 2),
            other => panic!("expected CoreError::KeymapUnknownCommand, got {other:?}"),
        }
    }
}
