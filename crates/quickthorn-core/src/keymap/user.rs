//! User keymap overrides store (Tasks 2.1 + 2.4): persists the user's
//! keybinding customizations — new/changed bindings AND explicit unbinds
//! (masks, Task 2.4) — in their own file, `keymap.toml`, at the platform
//! data directory (the same root [`crate::SettingsStore`]/
//! [`crate::ConnectionStore`] use).
//!
//! Overrides are stored as overrides, never as a flattened copy of the
//! effective map (keymap-customization spec): the [`UserOverrides`] this
//! store loads and saves holds only what the user actually touched. A chord
//! this file never mentions isn't written and keeps following the shipped
//! default (or preset, or terminal variant) when that layer changes —
//! that's what [`super::compose::compose`] relies on, layering this store's
//! result last.
//!
//! [`UserOverrides`] is a distinct type from [`Keymap`] on purpose, and the
//! distinction is load-bearing rather than decorative. An effective map and
//! an override document are structurally identical — both are chords mapped
//! to commands — so nothing but the type stops
//! [`save`](UserKeymapStore::save) from being handed the *composed* map,
//! which would flatten every shipped binding into the user's file and, since
//! [`Keymap::layered`] returns an empty mask set, silently drop every
//! unbind at the same time. Only this module can turn a [`Keymap`] into a
//! [`UserOverrides`] ([`UserOverrides::from_document`] is crate-private and
//! called from exactly one place: [`UserKeymapStore::load`], on a document
//! that came off disk in override form). See
//! [`save`](UserKeymapStore::save)'s own `compile_fail` example.
//!
//! Reuses the existing `[[binding]]`/`[[unbind]]` TOML loader
//! ([`super::loader::load`]) rather than inventing a second schema: a
//! missing file is not an error (no overrides yet, [`Keymap::default`]); a
//! malformed file (unparseable chord, unregistered command id) fails the
//! same way any other keymap document does, naming the offending binding.
//!
//! Mirrors [`crate::SettingsStore`]/[`crate::ConnectionStore`]'s shape
//! (`at`/`open_default`/`path`/atomic `save`) — this is the third such
//! store in the crate. Unlike [`crate::SettingsStore`]/
//! [`crate::SessionStore`] (their own dedicated error enum bridged into
//! [`CoreError`]), this store follows [`crate::ConnectionStore`]'s more
//! direct shape: parse failures already arrive as [`CoreError`] straight
//! out of [`super::loader::load`] ([`CoreError::KeymapChord`]/
//! [`CoreError::KeymapUnknownCommand`]/[`CoreError::KeymapSyntax`]), so
//! wrapping them in a second error type just to convert them back would add
//! a layer with nothing to say — only I/O failures need a new variant
//! ([`CoreError::KeymapIo`]).
//!
//! [`UserKeymapStore::at`]/[`open_default`](UserKeymapStore::open_default)
//! never read the file — constructing a store never requires successfully
//! loading its own contents. That matters for recovery: the
//! keymap-customization spec's "recovery does not require editing the file
//! by hand" scenario needs a reset command (a later unit's job) to be able
//! to call [`UserKeymapStore::save`] with a fresh, empty override map even
//! when the current on-disk file is malformed — a store that could only be
//! built by successfully parsing its own file would make that impossible.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::chord::Chord;
use super::loader::load;
use super::resolve::{Binding, Keymap};
use crate::command::CommandMeta;
use crate::error::{CoreError, Result};

/// The user's keymap override *document*: only the bindings they changed
/// and the chords they explicitly unbound — never the effective map.
///
/// Deliberately not a [`Keymap`] and deliberately not constructible from
/// one outside this module; see the module docs for why that distinction is
/// the only thing preventing an accidental `save(&composed)`.
///
/// [`Default`] is the empty document — no overrides at all, which is both
/// what a missing `keymap.toml` loads as and what a future `keymap reset`
/// writes to repair a broken one.
#[derive(Debug, Clone, Default)]
pub struct UserOverrides(Keymap);

impl UserOverrides {
    /// Wrap a document that was loaded *as* an override document.
    ///
    /// Crate-private and called from exactly one place
    /// ([`UserKeymapStore::load`]). Widening this to `pub` would reopen the
    /// hole the type exists to close.
    pub(crate) fn from_document(document: Keymap) -> Self {
        Self(document)
    }

    /// The layer [`super::compose::compose`] applies last.
    ///
    /// A borrow rather than a conversion: the composed result of layering
    /// this is a [`Keymap`] and must never be able to travel back here.
    pub fn layer(&self) -> &Keymap {
        &self.0
    }

    /// Pane and picker bindings this document overrides, in unspecified order.
    pub fn bindings(
        &self,
    ) -> impl Iterator<Item = (&[super::chord::Chord], &super::resolve::Binding)> {
        self.0.bindings().chain(self.0.picker_bindings())
    }

    /// Chords this document unbinds, in unspecified order.
    pub fn masked(&self) -> impl Iterator<Item = &[super::chord::Chord]> {
        self.0.masked()
    }

    /// Rebuild [`Self::0`] from `bindings`/`masked` maps this call already
    /// mutated — the one place every mutation method below funnels through,
    /// since [`Keymap`]'s own fields are private outside `super::resolve`
    /// and [`Keymap::from_bindings`] (the only constructor) always
    /// recomputes the prefix set from what it's given (see that function's
    /// doc comment on why a stale prefix would be a correctness hazard).
    fn rebuild(
        &mut self,
        bindings: HashMap<Vec<Chord>, Binding>,
        masked: HashSet<Vec<Chord>>,
        remove_scoped: Option<&[Chord]>,
    ) {
        let tree = self
            .0
            .tree_bindings()
            .filter(|(seq, _)| Some(*seq) != remove_scoped)
            .map(|(seq, binding)| (seq.to_vec(), binding.clone()))
            .collect();
        self.0 = Keymap::from_bindings(bindings, masked).with_tree_bindings(tree);
    }

    /// This document's current bindings/masks, each copied into a mutable
    /// map — the read half every mutation method starts from, since
    /// [`Keymap`] itself exposes only borrowing iterators
    /// ([`Self::bindings`]/[`Self::masked`]).
    fn snapshot(&self) -> (HashMap<Vec<Chord>, Binding>, HashSet<Vec<Chord>>) {
        let bindings = self
            .0
            .bindings()
            .map(|(seq, binding)| (seq.to_vec(), binding.clone()))
            .collect();
        let masked = self.0.masked().map(<[_]>::to_vec).collect();
        (bindings, masked)
    }

    /// Bind `sequence` to `binding` in this override document — the mutation
    /// behind `Command::RebindKey` (task 3.3). Deliberately unconditional:
    /// the keymap-customization spec is explicit that rebinding an
    /// already-bound chord SUCCEEDS rather than being refused ("deliberately
    /// moving a binding is the ordinary case").
    ///
    /// Also clears any prior MASK on `sequence` — a binding written here
    /// supersedes an earlier unbind of the same chord within this document,
    /// the same "later intent wins" rule `super::loader`'s within-document
    /// `[[binding]]`/`[[unbind]]` conflict resolution already applies to a
    /// document loaded from disk; without this, a chord the user unbound and
    /// then rebinds would still carry a stale mask that
    /// [`super::loader::load`] would silently re-apply on the next load
    /// (unbind wins there too), undoing the very rebind that just ran.
    ///
    /// `pub(crate)`: [`UserOverrides::from_document`] is crate-private
    /// precisely so nothing outside this crate can construct a document that
    /// isn't genuinely an override set (see the module docs); a `pub`
    /// mutator would reopen that hole from a different angle. The only
    /// caller is the shared [`super::rebind_key`] write service.
    pub(crate) fn set_binding(&mut self, sequence: Vec<Chord>, binding: Binding) {
        let picker = self
            .0
            .picker_bindings()
            .map(|(seq, binding)| (seq.to_vec(), binding.clone()))
            .collect();
        let (mut bindings, mut masked) = self.snapshot();
        masked.remove(&sequence);
        bindings.insert(sequence, binding);
        self.rebuild(bindings, masked, None);
        self.0 = self.0.clone().with_picker_bindings(picker);
    }

    /// Replace one action's scoped binding, retaining every global row/mask.
    pub(crate) fn set_picker_binding(&mut self, sequence: Vec<Chord>, binding: Binding) {
        let mut picker: HashMap<_, _> = self
            .0
            .picker_bindings()
            .filter(|(_, old)| old.command != binding.command)
            .map(|(seq, old)| (seq.to_vec(), old.clone()))
            .collect();
        picker.insert(sequence, binding);
        self.0 = self.0.clone().with_picker_bindings(picker);
    }

    /// Mask `sequence` in this override document — the mutation behind
    /// `Command::UnbindKey` (task 3.3/2.4). Removes any prior BINDING for
    /// `sequence` first, the mirror image of [`Self::set_binding`]'s mask
    /// removal: within one document, the two sets must never disagree.
    ///
    /// `pub(crate)`: see [`Self::set_binding`].
    pub(crate) fn mask(&mut self, sequence: Vec<Chord>) {
        let picker = self
            .0
            .picker_bindings()
            .filter(|(seq, _)| *seq != sequence)
            .map(|(seq, binding)| (seq.to_vec(), binding.clone()))
            .collect();
        let (mut bindings, mut masked) = self.snapshot();
        bindings.remove(&sequence);
        masked.insert(sequence.clone());
        self.rebuild(bindings, masked, Some(&sequence));
        self.0 = self.0.clone().with_picker_bindings(picker);
    }

    /// Drop this document's override for `sequence` entirely — no binding,
    /// no mask — the mutation behind `Command::ResetKeymap {chord: Some(_)}`
    /// (task 3.4): the chord goes back to resolving through whatever lower
    /// layer (shipped default, preset, terminal variant) would otherwise
    /// supply it, which is a different outcome from [`Self::mask`]
    /// (explicitly no command regardless of lower layers). A `sequence` this
    /// document never mentioned is a harmless no-op.
    ///
    /// `pub(crate)`: see [`Self::set_binding`].
    pub(crate) fn clear(&mut self, sequence: &[Chord]) {
        let picker = self
            .0
            .picker_bindings()
            .filter(|(seq, _)| *seq != sequence)
            .map(|(seq, binding)| (seq.to_vec(), binding.clone()))
            .collect();
        let (mut bindings, mut masked) = self.snapshot();
        bindings.remove(sequence);
        masked.remove(sequence);
        self.rebuild(bindings, masked, Some(sequence));
        self.0 = self.0.clone().with_picker_bindings(picker);
    }
}

/// Durable TOML store for the user's keymap overrides.
#[derive(Debug, Clone)]
pub struct UserKeymapStore {
    path: PathBuf,
}

/// Default on-disk path: `<data_dir>/keymap.toml`.
pub fn default_path() -> Result<PathBuf> {
    let dir =
        quickthorn_platform::paths::data_dir().map_err(|e| CoreError::KeymapIo(e.to_string()))?;
    Ok(dir.join("keymap.toml"))
}

impl UserKeymapStore {
    /// Store backed by an injectable path (tests, custom locations).
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Store at [`default_path`].
    pub fn open_default() -> Result<Self> {
        Ok(Self::at(default_path()?))
    }

    /// Path this store reads and writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Load the user's overrides, validated against `commands` the same
    /// way [`super::loader::load`] validates any keymap document (pass the
    /// real catalog, [`crate::command::phase2a_commands`], outside tests).
    /// A missing file yields an empty override document
    /// ([`UserOverrides::default`]) — not an error.
    pub fn load(&self, commands: &[CommandMeta]) -> Result<UserOverrides> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(UserOverrides::default())
            }
            Err(e) => return Err(CoreError::KeymapIo(e.to_string())),
        };
        load(&raw, commands).map(UserOverrides::from_document)
    }

    /// Persist `overrides` atomically: write a temp sibling, then rename it
    /// over the target, so a crash mid-save leaves the old complete file or
    /// the new one, never a partial (same shape as
    /// [`crate::SettingsStore::save`]). Writes exactly what `overrides`
    /// holds — its bindings as `[[binding]]`, its
    /// [masks](Keymap::masked) as `[[unbind]]` — never a flattened copy of
    /// some larger effective map.
    ///
    /// # The composed map is not an override document
    /// `overrides` is a [`UserOverrides`], not a [`Keymap`], and that is the
    /// only thing standing between a caller and the exact violation this
    /// store exists to prevent. A composed map (`compose`'s result) is a
    /// flattened copy of every shipped binding *and*
    /// [`Keymap::layered`] returns it with an empty mask set, so saving one
    /// would freeze today's defaults into the user's file and silently drop
    /// every unbind — while "only overrides are written" tests kept passing,
    /// because they only ever hand `save` a genuine override document.
    ///
    /// Handing it a composed map does not compile:
    /// ```compile_fail
    /// let store = quickthorn_core::UserKeymapStore::at("/tmp/quickthorn-doc-test.toml");
    /// let composed = quickthorn_core::default_keymap().unwrap();
    /// store.save(&composed).unwrap();
    /// ```
    ///
    /// Handing it an override document does — the argument type is the only
    /// difference between the two:
    /// ```
    /// let dir = tempfile::tempdir().unwrap();
    /// let store = quickthorn_core::UserKeymapStore::at(dir.path().join("keymap.toml"));
    /// store.save(&quickthorn_core::UserOverrides::default()).unwrap();
    /// ```
    pub fn save(&self, overrides: &UserOverrides) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| CoreError::KeymapIo(e.to_string()))?;
            }
        }

        let body = render_toml(overrides)?;

        let tmp = self.temp_path();
        std::fs::write(&tmp, body).map_err(|e| CoreError::KeymapIo(e.to_string()))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| CoreError::KeymapIo(e.to_string()))
    }

    /// Temp sibling the atomic save writes before renaming over the target.
    fn temp_path(&self) -> PathBuf {
        let mut name = self
            .path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        name.push(".tmp");
        self.path.with_file_name(name)
    }
}

#[derive(Debug, Serialize)]
struct RawKeymapDocOut {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    binding: Vec<RawBindingOut>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unbind: Vec<RawUnbindOut>,
}

#[derive(Debug, Serialize)]
struct RawBindingOut {
    chord: String,
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<toml::Value>,
}

#[derive(Debug, Serialize)]
struct RawUnbindOut {
    chord: String,
}

/// Render `overrides` in the same `[[binding]]`/`[[unbind]]` TOML shape
/// [`super::loader::load`] reads — sorted by chord so the on-disk file (a
/// file meant to be hand-editable, per the store's module docs) is stable
/// across saves rather than reordering on HashMap iteration order.
fn render_toml(overrides: &UserOverrides) -> Result<String> {
    let mut binding = Vec::new();
    let pane_and_picker = overrides
        .bindings()
        .map(|(seq, binding)| (seq, binding, None));
    let tree = overrides
        .0
        .tree_bindings()
        .map(|(seq, binding)| (seq, binding, Some("tree")));
    for (seq, b, scope) in pane_and_picker.chain(tree) {
        let args = if b.args.is_null() {
            None
        } else {
            Some(json_to_toml(&b.args)?)
        };
        binding.push(RawBindingOut {
            chord: super::chord::display_sequence(seq),
            command: b.command.clone(),
            scope,
            args,
        });
    }
    binding.sort_by(|a, b| (&a.chord, a.scope).cmp(&(&b.chord, b.scope)));

    let mut unbind: Vec<RawUnbindOut> = overrides
        .masked()
        .map(|seq| RawUnbindOut {
            chord: super::chord::display_sequence(seq),
        })
        .collect();
    unbind.sort_by(|a, b| a.chord.cmp(&b.chord));

    let doc = RawKeymapDocOut { binding, unbind };
    toml::to_string_pretty(&doc).map_err(|e| CoreError::KeymapIo(e.to_string()))
}

/// Convert a resolved binding's opaque `args` (`serde_json::Value`, per
/// [`super::loader`]'s module docs) back to `toml::Value` for serialization
/// — the inverse of `loader::load`'s `toml::Value` -> JSON conversion.
fn json_to_toml(value: &serde_json::Value) -> Result<toml::Value> {
    serde_json::from_value(value.clone())
        .map_err(|e| CoreError::KeymapIo(format!("binding args could not convert to TOML: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{Category, CommandId, NoArgs};
    use crate::keymap::Resolution;
    use std::collections::HashMap;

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

    fn temp_store() -> (tempfile::TempDir, UserKeymapStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("keymap.toml");
        (dir, UserKeymapStore::at(path))
    }

    /// Build a fixture override map directly (bypassing the loader, same
    /// pattern `resolve.rs`'s own tests use) so tests can construct masks
    /// without round-tripping through TOML first.
    fn overrides_from(bindings: Vec<(&str, &str)>, masks: Vec<&str>) -> UserOverrides {
        let mut map = HashMap::new();
        for (chord, command) in bindings {
            let seq = super::super::chord::parse_chord_sequence(chord)
                .expect("test chord text must parse");
            map.insert(
                seq,
                super::super::resolve::Binding {
                    command: command.to_string(),
                    args: serde_json::Value::Null,
                },
            );
        }
        let masked = masks
            .into_iter()
            .map(|c| {
                super::super::chord::parse_chord_sequence(c).expect("test chord text must parse")
            })
            .collect();
        UserOverrides::from_document(Keymap::from_bindings(map, masked))
    }

    /// `set_binding` (task 3.3's mutation seam): binding a chord this
    /// document previously MASKED must remove the mask, not leave both a
    /// binding and a mask for the same chord in one document — the same
    /// "later intent wins" rule `super::loader`'s within-document conflict
    /// resolution documents for `[[binding]]`/`[[unbind]]` naming the same
    /// chord.
    #[test]
    fn set_binding_adds_a_binding_and_clears_a_prior_mask_for_the_same_chord() {
        let mut overrides = overrides_from(vec![], vec!["Ctrl+Z"]);
        assert_eq!(overrides.masked().count(), 1, "fixture sanity");

        let seq = super::super::chord::parse_chord_sequence("Ctrl+Z").expect("parse");
        overrides.set_binding(
            seq,
            super::super::resolve::Binding {
                command: "nav.parent".to_string(),
                args: serde_json::Value::Null,
            },
        );

        assert_eq!(
            overrides.masked().count(),
            0,
            "a new binding must clear the chord's prior mask"
        );
        assert_eq!(overrides.bindings().count(), 1);
        let mut resolver = overrides.layer().resolver();
        assert_eq!(
            resolver.feed("Ctrl+Z".parse().expect("chord parses")),
            Resolution::Command {
                id: "nav.parent".to_string(),
                args: serde_json::Value::Null,
            }
        );
    }

    /// `set_binding` replacing an EXISTING binding for the same chord (the
    /// ordinary rebind case) — discriminating fixture: old and new commands
    /// differ, so a bug that kept the old binding is caught.
    #[test]
    fn set_binding_replaces_an_existing_binding_for_the_same_chord() {
        let mut overrides = overrides_from(vec![("Ctrl+Z", "nav.parent")], vec![]);

        let seq = super::super::chord::parse_chord_sequence("Ctrl+Z").expect("parse");
        overrides.set_binding(
            seq,
            super::super::resolve::Binding {
                command: "nav.enter".to_string(),
                args: serde_json::Value::Null,
            },
        );

        assert_eq!(
            overrides.bindings().count(),
            1,
            "rebinding an already-overridden chord must replace, not add a second entry"
        );
        let mut resolver = overrides.layer().resolver();
        assert_eq!(
            resolver.feed("Ctrl+Z".parse().expect("chord parses")),
            Resolution::Command {
                id: "nav.enter".to_string(),
                args: serde_json::Value::Null,
            },
            "the NEW command must win, not the old one"
        );
    }

    /// `mask` (task 3.4's mutation seam): masking a chord this document
    /// previously BOUND must remove the binding — the inverse of the above.
    #[test]
    fn mask_removes_a_prior_binding_for_the_same_chord() {
        let mut overrides = overrides_from(vec![("Ctrl+Z", "nav.parent")], vec![]);
        assert_eq!(overrides.bindings().count(), 1, "fixture sanity");

        let seq = super::super::chord::parse_chord_sequence("Ctrl+Z").expect("parse");
        overrides.mask(seq);

        assert_eq!(
            overrides.bindings().count(),
            0,
            "masking a chord must clear its prior binding in this document"
        );
        assert_eq!(overrides.masked().count(), 1);
        let mut resolver = overrides.layer().resolver();
        assert_eq!(
            resolver.feed("Ctrl+Z".parse().expect("chord parses")),
            Resolution::Unbound,
            "a masked chord resolves to nothing, without error"
        );
    }

    /// `clear` (task 3.4's reset seam): clearing a chord that is currently
    /// BOUND removes the override entirely, leaving neither a binding nor a
    /// mask — this is "reset one chord back to whatever a lower layer
    /// supplies", as distinct from `mask`, which explicitly asserts "no
    /// command" regardless of lower layers.
    #[test]
    fn clear_removes_a_bound_chords_override_entirely() {
        let mut overrides = overrides_from(vec![("Ctrl+Z", "nav.parent")], vec![]);
        let seq = super::super::chord::parse_chord_sequence("Ctrl+Z").expect("parse");

        overrides.clear(&seq);

        assert_eq!(overrides.bindings().count(), 0);
        assert_eq!(overrides.masked().count(), 0);
    }

    /// `clear` on a MASKED chord (not merely a bound one) — reset must undo
    /// an unbind just as it undoes a rebind.
    #[test]
    fn clear_removes_a_masked_chords_override_entirely() {
        let mut overrides = overrides_from(vec![], vec!["Ctrl+Z"]);
        let seq = super::super::chord::parse_chord_sequence("Ctrl+Z").expect("parse");

        overrides.clear(&seq);

        assert_eq!(overrides.bindings().count(), 0);
        assert_eq!(overrides.masked().count(), 0);
    }

    /// `clear` on a chord this document never mentions at all must be a
    /// harmless no-op, not a panic — "reset one chord" for a chord that was
    /// never overridden is a legitimate (if pointless) call.
    #[test]
    fn clear_on_an_untouched_chord_is_a_harmless_no_op() {
        let mut overrides = overrides_from(vec![("Ctrl+Y", "nav.parent")], vec![]);
        let seq = super::super::chord::parse_chord_sequence("Ctrl+Z").expect("parse");

        overrides.clear(&seq);

        assert_eq!(
            overrides.bindings().count(),
            1,
            "an unrelated chord's binding must survive"
        );
    }

    #[test]
    fn missing_file_loads_an_empty_override_map_without_error() {
        let (_dir, store) = temp_store();
        let keymap = store
            .load(&test_commands())
            .expect("a missing override file is not an error");
        assert_eq!(keymap.bindings().count(), 0);
        assert_eq!(keymap.masked().count(), 0);
    }

    #[test]
    fn malformed_chord_fails_loading_naming_the_offending_chord() {
        let (_dir, store) = temp_store();
        std::fs::write(
            store.path(),
            "[[binding]]\nchord = \"Ctrl+Bogus\"\ncommand = \"nav.parent\"\n",
        )
        .expect("write fixture");
        let err = store
            .load(&test_commands())
            .expect_err("a malformed chord must fail loading");
        match err {
            CoreError::KeymapChord { chord, .. } => assert_eq!(chord, "Ctrl+Bogus"),
            other => panic!("expected CoreError::KeymapChord, got {other:?}"),
        }
    }

    #[test]
    fn binding_to_unregistered_command_fails_loading() {
        let (_dir, store) = temp_store();
        std::fs::write(
            store.path(),
            "[[binding]]\nchord = \"Ctrl+Z\"\ncommand = \"nope.nope\"\n",
        )
        .expect("write fixture");
        let err = store
            .load(&test_commands())
            .expect_err("a binding to an unregistered command must fail loading");
        assert!(matches!(err, CoreError::KeymapUnknownCommand { .. }));
    }

    /// keymap-customization spec: "only overrides are written" — saving one
    /// small override must not enumerate the shipped default's ~50
    /// bindings, and loading it back must resolve exactly what was saved
    /// (not a no-op stub).
    #[test]
    fn round_trip_save_and_load_preserves_only_the_override_written() {
        let (_dir, store) = temp_store();
        let overrides = overrides_from(vec![("Ctrl+Z", "nav.parent")], vec![]);
        store.save(&overrides).expect("save");

        let loaded = store.load(&test_commands()).expect("load");
        assert_eq!(
            loaded.bindings().count(),
            1,
            "the file must hold only the written override, not a flattened default map"
        );

        let mut resolver = loaded.layer().resolver();
        assert_eq!(
            resolver.feed("Ctrl+Z".parse().expect("chord parses")),
            Resolution::Command {
                id: "nav.parent".to_string(),
                args: serde_json::Value::Null,
            }
        );
    }

    #[test]
    fn save_is_atomic_no_temp_file_left_behind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
        let overrides = overrides_from(vec![("Ctrl+Z", "nav.parent")], vec![]);
        store.save(&overrides).expect("save");

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name() != "keymap.toml")
            .collect();
        assert!(
            leftovers.is_empty(),
            "a completed save must leave no temp files, got: {leftovers:?}"
        );
    }

    #[test]
    fn stale_temp_file_from_interrupted_save_does_not_break_load_or_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
        store
            .save(&overrides_from(vec![("Ctrl+Z", "nav.parent")], vec![]))
            .expect("initial save");
        std::fs::write(dir.path().join("keymap.toml.tmp"), "not [ valid").expect("write stale tmp");

        let loaded = store
            .load(&test_commands())
            .expect("load ignores stale temp file");
        assert_eq!(loaded.bindings().count(), 1);

        store
            .save(&overrides_from(vec![], vec![]))
            .expect("save over stale tmp");
        let reloaded = store.load(&test_commands()).expect("reload");
        assert_eq!(reloaded.bindings().count(), 0);
    }

    /// keymap-customization spec, Task 2.4: "unbinding masks a shipped
    /// binding (resolving yields no command and no error)" + "a mask
    /// survives a restart". Saves a mask-only override, reloads it (the
    /// restart), and layers the reload against a base that DOES bind the
    /// masked chord — the composed result must be `Unbound`, never
    /// `Command` and never an error.
    #[test]
    fn unbind_mask_persists_across_a_reload_and_stays_unbound_after_layering() {
        let (_dir, store) = temp_store();
        let overrides = overrides_from(vec![], vec!["Ctrl+PgUp"]);
        store.save(&overrides).expect("save");

        let reloaded = store
            .load(&test_commands())
            .expect("reload (simulated restart)");
        assert_eq!(reloaded.bindings().count(), 0);
        assert_eq!(reloaded.masked().count(), 1);

        let base = overrides_from(vec![("Ctrl+PgUp", "nav.parent")], vec![]);
        let composed = Keymap::layered(base.layer(), reloaded.layer());
        let mut resolver = composed.resolver();
        assert_eq!(
            resolver.feed("Ctrl+PgUp".parse().expect("chord parses")),
            Resolution::Unbound,
            "a masked chord must resolve to nothing after a restart, not revert to the shipped \
             binding and not error"
        );
    }

    /// Args carried on a binding (opaque JSON, per `super::loader`'s module
    /// docs) must round-trip through the store's TOML -> JSON -> TOML path,
    /// not just the argument-less common case.
    #[test]
    fn binding_with_args_round_trips_through_save_and_load() {
        let (_dir, store) = temp_store();
        let mut map = HashMap::new();
        map.insert(
            super::super::chord::parse_chord_sequence("Ctrl+Z").expect("parse"),
            super::super::resolve::Binding {
                command: "nav.parent".to_string(),
                args: serde_json::json!({"pane": "left"}),
            },
        );
        let overrides =
            UserOverrides::from_document(Keymap::from_bindings(map, Default::default()));
        store.save(&overrides).expect("save");

        let loaded = store.load(&test_commands()).expect("load");
        let mut resolver = loaded.layer().resolver();
        assert_eq!(
            resolver.feed("Ctrl+Z".parse().expect("chord parses")),
            Resolution::Command {
                id: "nav.parent".to_string(),
                args: serde_json::json!({"pane": "left"}),
            }
        );
    }

    #[test]
    fn default_path_ends_with_keymap_toml() {
        let path = default_path().expect("data_dir resolves on CI/dev hosts");
        assert_eq!(
            path.file_name().and_then(|s| s.to_str()),
            Some("keymap.toml")
        );
    }
}
