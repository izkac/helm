//! The keymap layer (Task 4): turns key chords into command ids.
//!
//! `docs/ARCHITECTURE.md` §7 makes this a compatibility contract, not a
//! preference (founding principle P3): the shipped default map matches
//! Total Commander's bindings (§7.1), every deviation is documented
//! (§7.2), and group 9 snapshots the default map so a binding change fails
//! CI until the snapshot is updated deliberately.
//!
//! # Layout
//! - [`chord`] — [`Chord`], [`Key`], [`Modifiers`] (Task 4.2): the one
//!   chord parser/formatter in this crate. [`super::catalog`]'s
//!   `default_binding` strings and this module's TOML loader both parse
//!   through it.
//! - [`loader`] — [`load_keymap`] (Task 4.1): TOML keymap data ->
//!   validated [`Keymap`], failing loudly on an unparseable chord or a
//!   binding to an unregistered command id.
//! - [`resolve`] — [`Keymap`], [`Binding`], [`Resolution`], [`Resolver`]
//!   (Tasks 4.3 + 4.4): stateful chord resolution including multi-key
//!   prefix chords, and layering a variant map over a base map.
//! - [`default`] — [`default_keymap`] (Tasks 4.5 + 4.6): the shipped Total
//!   Commander default map, loaded from `default.toml` through the same
//!   loader as any other keymap, plus its snapshot guard.
//! - [`terminal`] — [`terminal_keymap`] / [`default_keymap_with_terminal`]
//!   (Phase 3½): terminal-safe alternates layered over the default map.
//! - [`user`] — [`UserKeymapStore`] and [`UserOverrides`] (Tasks 2.1 +
//!   2.4): the user's persisted keybinding overrides, including unbind
//!   masks, in their own `keymap.toml`. [`UserOverrides`] is a distinct
//!   type from [`Keymap`] so the *composed* map cannot be saved back over
//!   the user's file.
//! - [`compose`] — [`compose`](compose::compose) (Task 2.2): the full
//!   layer stack, default -> preset -> terminal variant -> user overrides.
//!   Its entry points take a [`KeymapSources`] naming the stores the caller
//!   already resolved, and answer with a [`ComposedKeymap`] that carries
//!   any user-config file it had to skip rather than failing the app.
//!
//! # Frontends forward keys; they do not map them to behavior
//! The keymap spec is explicit: chord resolution — modifier/named-key
//! parsing, multi-key prefix chords — happens in `quickthorn-core`. A frontend's
//! job is to feed raw key events into a [`Resolver`] and dispatch whatever
//! command id (if any) comes back; it must not hard-code its own
//! chord-to-command mapping.
//!
//! # No production caller yet
//! Nothing in this crate builds a live [`Resolver`] against a running
//! [`crate::Registry`] outside tests. The production callers are
//! `quickthorn-cli keymap resolve` (group 8) and the desktop shell (Phase 2B) —
//! neither exists yet. This module's job is the data and the resolution
//! algorithm; wiring a real key event source to it is later groups' work.

mod chord;
mod compose;
mod default;
mod details;
mod loader;
pub(crate) mod picker;
mod presets;
mod preview;
mod rebind;
mod resolve;
mod terminal;
mod user;

/// `pub(crate)`, not `pub`: `crate::dispatch`'s `RebindKey`/`UnbindKey`/
/// `ResetKeymap` arms are the one caller outside this module that needs to
/// turn a wire-level chord `String` into the same `Vec<Chord>` sequence key
/// [`resolve::Keymap`]'s bindings map uses — reusing the loader's own parser
/// rather than a second one, per this module's "the one chord parser in the
/// crate" rule (`chord`'s module docs). [`display_sequence`] is its inverse
/// and travels with it: `RebindKey`'s refusal for a sequence whose prefix is
/// already bound has to name that prefix back to the user in the same
/// notation they typed.
pub(crate) use chord::{display_sequence, parse_chord_sequence};
pub use chord::{Chord, Key, Modifiers};
pub use compose::{
    compose, default_keymap_from_attached_stores, default_keymap_from_attached_stores_with_variant,
    default_keymap_with_terminal_and_user_overrides, default_keymap_with_user_overrides,
    ComposedKeymap, KeymapConfigError, KeymapSources, KeymapVariant,
};
pub use default::default_keymap;
pub(crate) use details::favorite_bindings;
pub use details::{binding_detail, binding_target};
pub use loader::load as load_keymap;
pub use preview::binding_preview;
pub use rebind::{rebind_key, rebind_key_detailed};
pub use resolve::{Binding, Keymap, Resolution, Resolver};
pub use terminal::{default_keymap_with_terminal, terminal_keymap};
pub use user::{default_path as user_keymap_default_path, UserKeymapStore, UserOverrides};
