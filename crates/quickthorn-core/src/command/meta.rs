//! Command metadata: stable ids, human-readable titles, categories, typed
//! argument schemas, and default key bindings (Task 3.1).
//!
//! [`CommandMeta`] is pure data — no handler lives here. Handlers are
//! attached separately, against a caller-chosen dispatch context, by
//! [`crate::Registry::attach_handler`] (see `registry.rs`); the group that
//! owns that context (the workspace: group 5) does the attaching, not this
//! module.

use std::fmt;

use schemars::gen::SchemaGenerator;
use schemars::schema::RootSchema;
use schemars::JsonSchema;

/// Stable string identifier for a registered command, e.g. `nav.parent`.
///
/// `area.verb` style, per `docs/ARCHITECTURE.md` §6 (`panel.switch`,
/// `file.copy`, `nav.parent`). Wraps a `&'static str`: every command id in
/// this codebase is a compile-time constant, so there is no owned-`String`
/// variant to keep in sync.
///
/// Renaming an id is a breaking change to group 4's keymap bindings and
/// group 9's snapshot — see [`CommandMeta`]'s doc comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CommandId(&'static str);

impl CommandId {
    /// Build a command id from a `&'static str` literal.
    pub const fn new(id: &'static str) -> Self {
        Self(id)
    }

    /// Borrow the id as a plain string slice.
    pub fn as_str(&self) -> &'static str {
        self.0
    }
}

impl fmt::Display for CommandId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// Lets a [`Registry`](crate::Registry) be looked up by a borrowed `&str`
/// (the shape [`crate::Registry::dispatch`]'s caller actually has — a
/// runtime id from the wire or a CLI argument, not necessarily a
/// `'static` one) without first constructing a [`CommandId`].
impl std::borrow::Borrow<str> for CommandId {
    fn borrow(&self) -> &str {
        self.0
    }
}

/// Grouping shown in command enumeration and the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    /// Pane-column-level actions (switch active side, swap panes).
    Panel,
    /// Directory navigation within a pane (enter, parent, root, refresh,
    /// open-in-other-pane, quick filter).
    Navigation,
    /// Tab lifecycle within a pane column.
    Tabs,
    /// Per-tab directory history.
    History,
    /// The directory hotlist (favorites).
    Hotlist,
    /// File operations that go through the operation queue.
    File,
    /// Cursor movement within the active view (up/down/first/last/paging/
    /// direct row). Distinct from `Navigation` the same way `History` is:
    /// it moves within the current listing rather than between
    /// directories.
    Cursor,
    /// Selection-set commands.
    Selection,
    /// The command palette itself.
    Palette,
    /// Shell-level presentation settings (`ui.*` — e.g. theme cycling).
    Ui,
}

/// One command's complete, static metadata: id, title, category, argument
/// schema, and default key binding.
///
/// Constructed once per command by [`crate::phase2a_commands`]; never
/// mutated afterward. Group 4's keymap loader validates that every TOML
/// binding names an id registered here; group 9 snapshots `id` +
/// `args_schema` + `default_binding` as the mechanically enforced Total
/// Commander compatibility contract (`docs/ARCHITECTURE.md` §7) — so ids,
/// once shipped, are as stable as a public API.
#[derive(Debug, Clone)]
pub struct CommandMeta {
    /// Stable identifier, e.g. `nav.parent`.
    pub id: CommandId,
    /// Human-readable title shown in enumeration and the palette.
    pub title: &'static str,
    /// Palette/enumeration grouping.
    pub category: Category,
    /// JSON Schema for this command's argument type, generated via
    /// `schemars` at construction time (see [`Self::new`]) — Task 3.1's
    /// "typed argument schema registration".
    pub args_schema: RootSchema,
    /// Non-null arguments allowed in a persisted user binding, if opted in.
    pub binding_args_schema: Option<RootSchema>,
    /// A plain chord string for group 4's parser to consume, e.g.
    /// `"Ctrl+PgUp"`. Chord *parsing and resolution* is deliberately not
    /// this module's job — see `docs/ARCHITECTURE.md` §7 and the
    /// command-registry spec's note that default bindings are data, not
    /// behavior. `None` means unbound by default.
    pub default_binding: Option<&'static str>,
    /// One sentence about what running this command actually does, when the
    /// title cannot carry it. `None` for the commands whose title says
    /// everything — this field exists for the ones where it does not, such as
    /// `file.properties`, which opens the operating system's dialog and falls
    /// back to Quickthorn's own (command-registry spec, "The Properties command
    /// describes what it actually opens").
    pub description: Option<&'static str>,
    /// Why the command cannot run. `None` means the catalog does not mark it
    /// unavailable. The palette copies this onto the wire.
    pub unavailable_reason: Option<&'static str>,
    /// Protocol plumbing a frontend runs on the user's behalf (a context
    /// menu's selection token, a connection attempt's stage), never a user
    /// action on its own. Enumerated like any command; palettes hide it.
    pub internal: bool,
}

impl CommandMeta {
    /// Build metadata for a command whose arguments deserialize as `A`.
    ///
    /// `A` is the same type a later
    /// `Registry::attach_handler::<A, _>` call must use for this id — see
    /// `registry.rs`'s module docs for why that keeps `args_schema` and the
    /// eventual handler's runtime validation from disagreeing.
    pub fn new<A: JsonSchema>(
        id: CommandId,
        title: &'static str,
        category: Category,
        default_binding: Option<&'static str>,
    ) -> Self {
        let args_schema = SchemaGenerator::default().into_root_schema_for::<A>();
        Self {
            id,
            title,
            category,
            args_schema,
            binding_args_schema: None,
            default_binding,
            description: None,
            unavailable_reason: None,
            internal: false,
        }
    }

    /// Attach the longer description enumeration carries alongside the title.
    #[must_use]
    pub fn with_description(mut self, description: &'static str) -> Self {
        self.description = Some(description);
        self
    }

    /// Mark the command unavailable, with the reason a palette shows.
    #[must_use]
    pub fn with_unavailable_reason(mut self, reason: &'static str) -> Self {
        self.unavailable_reason = Some(reason);
        self
    }

    /// Mark the command as frontend plumbing (see [`Self::internal`]).
    #[must_use]
    pub fn internal(mut self) -> Self {
        self.internal = true;
        self
    }

    #[must_use]
    pub fn with_binding_args<A: JsonSchema>(mut self) -> Self {
        self.binding_args_schema = Some(SchemaGenerator::default().into_root_schema_for::<A>());
        self
    }
}
