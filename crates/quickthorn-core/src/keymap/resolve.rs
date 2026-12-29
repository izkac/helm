//! Chord resolution (Task 4.3) and variant layering (Task 4.4).
//!
//! A [`Keymap`] is validated, immutable binding data (built by
//! [`super::loader::load`] or [`super::default::default_keymap`]).
//! [`Resolver`] is the small piece of state a frontend holds to feed key
//! events one at a time and drive multi-key prefix chords — modeled as
//! [`Resolution`], a three-way enum rather than `Option<Option<_>>`, per
//! the keymap spec's three scenarios: resolved, pending, unbound.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::chord::Chord;

/// One resolved binding: the command id to dispatch, plus any fixed
/// arguments baked into this specific chord (e.g. which pane `Alt+F1`
/// targets — see `docs/ARCHITECTURE.md` §7.1's `Alt+F1`/`Alt+F2` and
/// `Ctrl+Left`/`Ctrl+Right` rows). `args` is `Value::Null` for bindings
/// with no fixed arguments (the common case).
#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    /// The command id this chord dispatches.
    pub command: String,
    /// Fixed arguments for this specific chord, or `Value::Null`.
    pub args: Value,
}

/// A validated chord -> command map: the shipped default map, a loaded
/// custom map, or a variant layered over a base (Task 4.4). Immutable once
/// built; [`Resolver`] holds the only mutable state (pending prefix keys).
#[derive(Debug, Clone, Default)]
pub struct Keymap {
    bindings: HashMap<Vec<Chord>, Binding>,
    /// Exact winning user rows, retained through layering even when their
    /// arguments happen to equal a shipped binding's fixed arguments.
    user_bindings: HashSet<Vec<Chord>>,
    /// The existing TOML grammar can bind a chord once in each scope.
    /// These entries never enter the workspace resolver or its audit.
    picker_bindings: HashMap<Vec<Chord>, Binding>,
    tree_bindings: HashMap<Vec<Chord>, Binding>,
    tree_prefixes: HashSet<Vec<Chord>>,
    /// Chord sequences this map explicitly masks: bound to nothing, on
    /// purpose (Task 2.4's unbind). Populated only from a document's
    /// `[[unbind]]` entries ([`super::loader::load`]); consulted by
    /// [`Self::layered`], which removes `base`'s binding for the same
    /// sequence rather than leaving it merely unaddressed — that
    /// distinction is what lets an unbind persist across layering and a
    /// restart instead of reverting to whatever an earlier layer bound.
    masked: HashSet<Vec<Chord>>,
    /// Every proper prefix of every binding's chord sequence — precomputed
    /// so [`Resolver::feed`] can tell "pending" from "unbound" in O(1)
    /// without rescanning all bindings per key event.
    prefixes: HashSet<Vec<Chord>>,
}

fn derive_prefixes(bindings: &HashMap<Vec<Chord>, Binding>) -> HashSet<Vec<Chord>> {
    let mut prefixes = HashSet::new();
    for seq in bindings.keys() {
        for len in 1..seq.len() {
            prefixes.insert(seq[..len].to_vec());
        }
    }
    prefixes
}

impl Keymap {
    /// Build a [`Keymap`] from already-validated bindings and masks (the
    /// loader's job, `super::loader::load`, is producing this map; this
    /// constructor does no validation itself). `prefixes` is always
    /// recomputed from `bindings` here — never carried over from a caller
    /// — so a removed binding can never leave a stale prefix entry behind
    /// (Problem B: a stale prefix would make [`Resolver::feed`] report
    /// `Pending` forever for a sequence that can no longer complete).
    pub(crate) fn from_bindings(
        bindings: HashMap<Vec<Chord>, Binding>,
        masked: HashSet<Vec<Chord>>,
    ) -> Self {
        let prefixes = derive_prefixes(&bindings);
        let user_bindings = bindings.keys().cloned().collect();
        Self {
            bindings,
            user_bindings,
            picker_bindings: HashMap::new(),
            tree_bindings: HashMap::new(),
            tree_prefixes: HashSet::new(),
            masked,
            prefixes,
        }
    }

    pub(crate) fn with_shipped_bindings(mut self) -> Self {
        self.user_bindings.clear();
        self
    }

    /// Whether this effective row originated in an opaque user document.
    pub fn binding_is_user(&self, sequence: &[Chord]) -> bool {
        self.user_bindings.contains(sequence)
    }

    pub(crate) fn with_picker_bindings(mut self, bindings: HashMap<Vec<Chord>, Binding>) -> Self {
        self.picker_bindings = bindings;
        self
    }

    pub(crate) fn picker_bindings(&self) -> impl Iterator<Item = (&[Chord], &Binding)> {
        self.picker_bindings
            .iter()
            .map(|(sequence, binding)| (sequence.as_slice(), binding))
    }

    pub(crate) fn with_tree_bindings(mut self, bindings: HashMap<Vec<Chord>, Binding>) -> Self {
        self.tree_prefixes = derive_prefixes(&bindings);
        self.tree_bindings = bindings;
        self
    }

    pub(crate) fn tree_bindings(&self) -> impl Iterator<Item = (&[Chord], &Binding)> {
        self.tree_bindings
            .iter()
            .map(|(sequence, binding)| (sequence.as_slice(), binding))
    }

    /// Layer `variant` over `base` (Task 4.4) without mutating either:
    /// every chord sequence `variant` binds either adds a new binding or
    /// overrides `base`'s binding for that exact sequence — `base` itself
    /// is untouched, so it can be layered with a different variant
    /// elsewhere. Ties go to `variant` (keymap spec: "the variant's
    /// binding wins").
    ///
    /// Every sequence `variant` [masks](Self::masked) (Task 2.4) is
    /// removed from `base`'s bindings first, so an unbind wins over
    /// whatever `base` bound there — and because the result is built
    /// through [`Self::from_bindings`], its prefix set is recomputed from
    /// the post-removal bindings, not copied from `base`'s stale one.
    ///
    /// # The result carries no masks, and is not an override document
    /// The returned map's [mask set](Self::masked) is **empty** — correct,
    /// because every mask has already been applied by removing the binding
    /// it addressed, so re-layering the result would not re-remove
    /// anything. The consequence is that a layered map can never round-trip
    /// back into a `keymap.toml`: writing one out would emit no `[[unbind]]`
    /// at all, losing every unbind the user made, on top of flattening every
    /// shipped binding into their file. That is why
    /// [`UserKeymapStore::save`](super::user::UserKeymapStore::save) takes a
    /// [`UserOverrides`](super::user::UserOverrides) and not a `Keymap`, and
    /// why nothing outside `super::user` can build one from a `Keymap`.
    pub fn layered(base: &Keymap, variant: &Keymap) -> Keymap {
        let mut bindings = base.bindings.clone();
        let mut user_bindings = base.user_bindings.clone();
        let mut tree_bindings = base.tree_bindings.clone();
        for chord in &variant.masked {
            bindings.remove(chord);
            user_bindings.remove(chord);
            tree_bindings.remove(chord);
        }
        for (chord, binding) in &variant.bindings {
            bindings.insert(chord.clone(), binding.clone());
            if variant.binding_is_user(chord) {
                user_bindings.insert(chord.clone());
            } else {
                user_bindings.remove(chord);
            }
        }
        tree_bindings.extend(variant.tree_bindings.clone());
        let mut effective =
            Keymap::from_bindings(bindings, HashSet::new()).with_tree_bindings(tree_bindings);
        effective.user_bindings = user_bindings;
        effective
    }

    /// Start a fresh chord-resolution session against this map (Task 4.3).
    pub fn resolver(&self) -> Resolver<'_> {
        Resolver {
            keymap: self,
            pending: Vec::new(),
            tree_focused: false,
        }
    }

    /// Resolve folder tree bindings first, with pane bindings as a fallback.
    pub fn tree_resolver(&self) -> Resolver<'_> {
        Resolver {
            tree_focused: true,
            ..self.resolver()
        }
    }

    /// Every binding in this map, in unspecified order (callers that need
    /// a stable order, like Task 4.6's snapshot, sort first).
    pub fn bindings(&self) -> impl Iterator<Item = (&[Chord], &Binding)> {
        self.bindings
            .iter()
            .map(|(seq, binding)| (seq.as_slice(), binding))
    }

    /// Every chord sequence this map masks (Task 2.4), in unspecified
    /// order: bound to nothing, deliberately — distinct from a sequence
    /// this map simply never mentions. Exposed so a store
    /// (`super::user::UserKeymapStore`) can persist a loaded override map's
    /// masks back out as `[[unbind]]` entries.
    pub fn masked(&self) -> impl Iterator<Item = &[Chord]> {
        self.masked.iter().map(Vec::as_slice)
    }

    /// Number of distinct chord sequences bound.
    pub fn len(&self) -> usize {
        self.bindings.len()
    }

    /// Whether this map has no bindings at all.
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }
}

/// Outcome of feeding one chord into a [`Resolver`] (Task 4.3): a chord
/// resolution has exactly three outcomes — this is that enum, not
/// `Option<Option<_>>`.
#[derive(Debug, Clone, PartialEq)]
pub enum Resolution {
    /// The fed chord (possibly completing a pending prefix) resolved to
    /// this command.
    Command {
        /// The resolved command id.
        id: String,
        /// Fixed arguments for this binding, or `Value::Null`.
        args: Value,
    },
    /// The fed chord (possibly extending a pending prefix) is a proper
    /// prefix of at least one longer binding; the resolver now awaits the
    /// next chord to complete it.
    Pending,
    /// No binding, complete or pending, matches the fed chord(s). Not an
    /// error — the keymap spec is explicit: "a chord with no binding
    /// returns no command and raises no error".
    Unbound,
}

/// Stateful chord resolution against a [`Keymap`] (Task 4.3): holds
/// whatever prefix chords have been fed so far, so a frontend can drive it
/// one key event at a time and cancel a pending prefix (e.g. on Escape).
pub struct Resolver<'a> {
    keymap: &'a Keymap,
    pending: Vec<Chord>,
    tree_focused: bool,
}

impl Resolver<'_> {
    /// Feed one chord (the next key event) and resolve.
    ///
    /// - Pending sequence + this chord exactly matches a binding ->
    ///   [`Resolution::Command`], pending state clears.
    /// - Pending sequence + this chord is a proper prefix of some longer
    ///   binding -> [`Resolution::Pending`], the chord is kept for the next
    ///   call.
    /// - Neither -> [`Resolution::Unbound`], pending state clears — an
    ///   unrecognized chord cancels whatever prefix was in progress rather
    ///   than leaving the resolver stuck.
    pub fn feed(&mut self, chord: Chord) -> Resolution {
        let mut sequence = std::mem::take(&mut self.pending);
        sequence.push(chord);

        let binding = if self.tree_focused {
            let binding = self.keymap.tree_bindings.get(&sequence);
            if binding.is_none() && self.keymap.tree_prefixes.contains(&sequence) {
                self.pending = sequence;
                return Resolution::Pending;
            }
            binding.or_else(|| self.keymap.bindings.get(&sequence))
        } else {
            self.keymap.bindings.get(&sequence)
        };
        if let Some(binding) = binding {
            Resolution::Command {
                id: binding.command.clone(),
                args: binding.args.clone(),
            }
        } else if self.keymap.prefixes.contains(&sequence) {
            self.pending = sequence;
            Resolution::Pending
        } else {
            Resolution::Unbound
        }
    }

    /// Cancel a pending prefix chord, discarding whatever keys were fed so
    /// far this sequence (e.g. the user pressed Escape).
    pub fn cancel(&mut self) {
        self.pending.clear();
    }

    /// Whether a prefix chord is currently pending.
    pub fn is_pending(&self) -> bool {
        !self.pending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn binding(command: &str) -> Binding {
        Binding {
            command: command.to_string(),
            args: Value::Null,
        }
    }

    fn keymap_from(pairs: Vec<(&str, &str)>) -> Keymap {
        let mut bindings = HashMap::new();
        for (chord_text, command) in pairs {
            let seq = super::super::chord::parse_chord_sequence(chord_text)
                .expect("test chord text must parse");
            bindings.insert(seq, binding(command));
        }
        Keymap::from_bindings(bindings, HashSet::new())
    }

    #[test]
    fn single_chord_binding_resolves_directly() {
        let keymap = keymap_from(vec![("Ctrl+PgUp", "nav.parent")]);
        let mut resolver = keymap.resolver();
        let chord = Chord::from_str("Ctrl+PgUp").expect("parse");
        assert_eq!(
            resolver.feed(chord),
            Resolution::Command {
                id: "nav.parent".to_string(),
                args: Value::Null
            }
        );
    }

    #[test]
    fn unbound_chord_resolves_to_nothing_without_error() {
        let keymap = keymap_from(vec![("Ctrl+PgUp", "nav.parent")]);
        let mut resolver = keymap.resolver();
        let chord = Chord::from_str("F9").expect("parse");
        assert_eq!(resolver.feed(chord), Resolution::Unbound);
    }

    #[test]
    fn first_key_of_two_key_prefix_reports_pending() {
        let keymap = keymap_from(vec![("Ctrl+K, Ctrl+S", "workspace.save_layout")]);
        let mut resolver = keymap.resolver();
        let first = Chord::from_str("Ctrl+K").expect("parse");
        assert_eq!(resolver.feed(first), Resolution::Pending);
        assert!(resolver.is_pending());
    }

    #[test]
    fn second_key_of_pending_prefix_resolves_and_clears_pending() {
        let keymap = keymap_from(vec![("Ctrl+K, Ctrl+S", "workspace.save_layout")]);
        let mut resolver = keymap.resolver();
        resolver.feed(Chord::from_str("Ctrl+K").expect("parse"));

        let second = Chord::from_str("Ctrl+S").expect("parse");
        assert_eq!(
            resolver.feed(second),
            Resolution::Command {
                id: "workspace.save_layout".to_string(),
                args: Value::Null,
            }
        );
        assert!(
            !resolver.is_pending(),
            "pending state must clear after resolving"
        );
    }

    #[test]
    fn wrong_second_key_after_prefix_is_unbound_and_clears_pending() {
        let keymap = keymap_from(vec![("Ctrl+K, Ctrl+S", "workspace.save_layout")]);
        let mut resolver = keymap.resolver();
        resolver.feed(Chord::from_str("Ctrl+K").expect("parse"));

        let wrong = Chord::from_str("F1").expect("parse");
        assert_eq!(resolver.feed(wrong), Resolution::Unbound);
        assert!(!resolver.is_pending());
    }

    #[test]
    fn cancel_clears_pending_state() {
        let keymap = keymap_from(vec![("Ctrl+K, Ctrl+S", "workspace.save_layout")]);
        let mut resolver = keymap.resolver();
        resolver.feed(Chord::from_str("Ctrl+K").expect("parse"));
        assert!(resolver.is_pending());

        resolver.cancel();
        assert!(!resolver.is_pending());

        // After cancel, `Ctrl+S` alone (not preceded by `Ctrl+K`) must not
        // spuriously resolve the two-key binding.
        let second = Chord::from_str("Ctrl+S").expect("parse");
        assert_eq!(resolver.feed(second), Resolution::Unbound);
    }

    #[test]
    fn variant_adds_an_alternate_chord_for_an_already_bound_command() {
        let base = keymap_from(vec![("Alt+F1", "panel.drive_menu")]);
        let variant = keymap_from(vec![("Ctrl+Alt+D", "panel.drive_menu")]);
        let layered = Keymap::layered(&base, &variant);

        let mut base_resolver = layered.resolver();
        let base_chord = Chord::from_str("Alt+F1").expect("parse");
        assert_eq!(
            base_resolver.feed(base_chord),
            Resolution::Command {
                id: "panel.drive_menu".to_string(),
                args: Value::Null
            },
            "base's original chord must still resolve"
        );

        let mut variant_resolver = layered.resolver();
        let alternate_chord = Chord::from_str("Ctrl+Alt+D").expect("parse");
        assert_eq!(
            variant_resolver.feed(alternate_chord),
            Resolution::Command {
                id: "panel.drive_menu".to_string(),
                args: Value::Null
            },
            "variant's added alternate chord must resolve to the same command"
        );
    }

    #[test]
    fn variant_overrides_a_base_binding_for_the_same_chord() {
        let base = keymap_from(vec![("Ctrl+F", "nav.quick_filter")]);
        let variant = keymap_from(vec![("Ctrl+F", "palette.open")]);
        let layered = Keymap::layered(&base, &variant);

        let mut resolver = layered.resolver();
        let chord = Chord::from_str("Ctrl+F").expect("parse");
        assert_eq!(
            resolver.feed(chord),
            Resolution::Command {
                id: "palette.open".to_string(),
                args: Value::Null
            },
            "variant's binding must win over base's for the same chord"
        );
    }

    fn masked_chord(chord_text: &str) -> Vec<Chord> {
        super::super::chord::parse_chord_sequence(chord_text).expect("test chord text must parse")
    }

    /// Task 2.4: a variant that masks a chord removes `base`'s binding for
    /// it entirely — resolution must be `Unbound` (no command, no error),
    /// not a revert to the shipped binding.
    #[test]
    fn variant_mask_removes_a_base_binding_and_resolves_unbound() {
        let base = keymap_from(vec![("Ctrl+PgUp", "nav.parent")]);
        let mut masked = HashSet::new();
        masked.insert(masked_chord("Ctrl+PgUp"));
        let variant = Keymap::from_bindings(HashMap::new(), masked);

        let layered = Keymap::layered(&base, &variant);
        let mut resolver = layered.resolver();
        assert_eq!(
            resolver.feed(Chord::from_str("Ctrl+PgUp").expect("parse")),
            Resolution::Unbound,
            "a masked chord must resolve to nothing, without error"
        );
    }

    /// Task 2.4 / Problem B: masking a binding whose sequence is a prefix
    /// SOURCE (the first chord of a longer sequence) must recompute the
    /// prefix set, not just remove the completed entry. A stale prefix
    /// entry would make the resolver report `Pending` forever for a
    /// sequence that can no longer complete — the mutation-testing trap
    /// the brief names explicitly. The shipped default map has no
    /// multi-key sequence to exercise this against (confirmed against
    /// `default.toml`), so this builds its own two-key fixture.
    #[test]
    fn masking_a_multi_key_binding_recomputes_prefixes_so_its_first_chord_is_unbound_not_pending() {
        let base = keymap_from(vec![("Ctrl+K, Ctrl+S", "workspace.save_layout")]);

        // Sanity check on the un-masked base: the first key alone must be
        // Pending — this is what would go stale if masking didn't
        // recompute the prefix set.
        let mut sanity_resolver = base.resolver();
        assert_eq!(
            sanity_resolver.feed(Chord::from_str("Ctrl+K").expect("parse")),
            Resolution::Pending,
            "fixture sanity check: the un-masked two-key binding must make its first chord Pending"
        );

        let mut masked = HashSet::new();
        masked.insert(masked_chord("Ctrl+K, Ctrl+S"));
        let variant = Keymap::from_bindings(HashMap::new(), masked);
        let layered = Keymap::layered(&base, &variant);

        let mut resolver = layered.resolver();
        assert_eq!(
            resolver.feed(Chord::from_str("Ctrl+K").expect("parse")),
            Resolution::Unbound,
            "once the two-key binding is masked, its first chord must report Unbound, not a \
             stale Pending that swallows the next keystroke"
        );
    }
}
