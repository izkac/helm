//! Generic dispatch machinery (Tasks 3.2, 3.3, 3.4): [`Registry`] maps a
//! [`CommandId`] to its [`CommandMeta`] and, once attached, a handler
//! closure over a caller-supplied dispatch context `C`.
//!
//! # Why dispatch validates by deserializing, not by walking a JSON Schema
//! [`CommandMeta::args_schema`] (a `schemars`-generated JSON Schema) exists
//! for documentation and group 9's snapshot gate — it is not consulted at
//! dispatch time. Instead, [`Registry::attach_handler`]`::<A, _>` captures
//! the concrete argument type `A` and [`Self::dispatch`] deserializes the
//! caller's [`serde_json::Value`] into it before the handler ever runs: a
//! value that doesn't fit `A` fails to deserialize, which IS "validated
//! against the registered schema" for our purposes, without a second,
//! independent JSON-Schema-validator dependency that could disagree with
//! what the handler actually accepts.
//!
//! # No production caller yet (Phase 2A group 3)
//! Nothing in this crate builds a `Registry<C>` for a real `C`, or calls
//! [`Self::dispatch`], outside `#[cfg(test)]`. The real dispatch context
//! (the workspace) doesn't exist until group 5; `quickthorn-api`'s
//! `Command::Execute` (group 7) and `quickthorn-cli commands` (group 8) are the
//! eventual production callers. [`crate::phase2a_commands`] is metadata
//! only — see its module docs (`catalog.rs`) — so there is currently no
//! path from a real id to a running handler anywhere in this build.
//!
//! # How group 5 attaches real handlers without editing this module
//! No longer hypothetical — [`crate::workspace::commands::build_registry`]
//! is the real thing this module docs described in advance; the excerpt
//! below is a compiled, executed doctest against the actual `Workspace` API
//! (not `workspace.navigate_parent(workspace.active_pane())`, which never
//! existed — `Workspace::parent` takes no arguments and acts on the active
//! side implicitly):
//! ```
//! use quickthorn_core::{phase2a_commands, CommandId, NoArgs, Registry, Workspace};
//!
//! let mut registry = Registry::<Workspace>::new();
//! for meta in phase2a_commands() {
//!     registry.register_meta(meta).expect("catalog ids must be unique");
//! }
//! registry
//!     .attach_handler::<NoArgs, _>(
//!         CommandId::new("nav.parent"),
//!         |workspace: &mut Workspace, _args: NoArgs| workspace.parent(),
//!     )
//!     .expect("nav.parent is registered by phase2a_commands");
//! // ...repeat for every command this group implements — see
//! // `workspace::commands::build_registry` for the real, complete list.
//! ```

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde_json::Value;

use super::fuzzy;
use super::meta::{CommandId, CommandMeta};
use crate::error::{CoreError, Result};

/// A type-erased handler: deserializes its `Value` argument internally (see
/// module docs), so every entry in [`Registry`] is homogeneous over `C`
/// despite each command's argument type differing.
type Handler<C> = Box<dyn Fn(&mut C, Value) -> Result<()> + Send + Sync>;

/// The deserialization half of a [`Handler`], on its own: "would `dispatch`
/// accept this value?", answerable without a `&mut C` and without running
/// anything. Captured from the same `A` the handler was attached with — see
/// [`Registry::validate_args`].
type ArgCheck = Box<dyn Fn(&Value) -> Result<()> + Send + Sync>;

fn argument_error(id: &str, error: serde_json::Error) -> CoreError {
    let message = if id == "archive.unlock" {
        "Expected an archive path and password".into()
    } else if matches!(
        id,
        "hotlist.import.preview"
            | "hotlist.import.apply"
            | "hotlist.import.cancel"
            | "hotlist.export"
    ) {
        "Invalid favorites import/export arguments".into()
    } else {
        error.to_string()
    };
    CoreError::InvalidArguments {
        id: id.into(),
        message,
    }
}

struct Entry<C> {
    meta: CommandMeta,
    handler: Option<Handler<C>>,
    arg_check: Option<ArgCheck>,
}

/// A command registry generic over its dispatch context `C`.
///
/// Metadata and handlers are attached in two separate steps
/// ([`Self::register_meta`], [`Self::attach_handler`]) precisely so a
/// catalog of metadata (like [`crate::phase2a_commands`]) can exist and be
/// enumerated/fuzzy-matched/validated-against (by group 4's keymap loader)
/// before any handler exists for it — see the module docs' "no production
/// caller yet" section.
pub struct Registry<C> {
    entries: BTreeMap<CommandId, Entry<C>>,
}

impl<C> Default for Registry<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C> Registry<C> {
    /// An empty registry.
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Register a command's metadata. No handler is attached — dispatching
    /// this id before [`Self::attach_handler`] is called returns
    /// [`CoreError::CommandNotWired`].
    ///
    /// # Errors
    /// [`CoreError::DuplicateCommand`] if `meta.id` is already registered.
    pub fn register_meta(&mut self, meta: CommandMeta) -> Result<()> {
        if self.entries.contains_key(&meta.id) {
            return Err(CoreError::DuplicateCommand(meta.id.to_string()));
        }
        self.entries.insert(
            meta.id,
            Entry {
                meta,
                handler: None,
                arg_check: None,
            },
        );
        Ok(())
    }

    /// Attach a handler to an already-registered id.
    ///
    /// `A` is the concrete type the handler receives; [`Self::dispatch`]
    /// deserializes the caller's [`serde_json::Value`] into `A` before
    /// invoking `handler` — a failed deserialization is returned as
    /// [`CoreError::InvalidArguments`] and `handler` is never called (see
    /// module docs for why this counts as schema validation).
    ///
    /// # Errors
    /// [`CoreError::UnknownCommand`] if `id` was never registered via
    /// [`Self::register_meta`] — handlers can only be attached to metadata
    /// that already exists.
    pub fn attach_handler<A, F>(&mut self, id: CommandId, handler: F) -> Result<()>
    where
        A: DeserializeOwned + 'static,
        F: Fn(&mut C, A) -> Result<()> + Send + Sync + 'static,
    {
        let entry = self
            .entries
            .get_mut(&id)
            .ok_or_else(|| CoreError::UnknownCommand(id.to_string()))?;
        let check_id = id.to_string();
        entry.arg_check = Some(Box::new(move |value: &Value| {
            serde_json::from_value::<A>(value.clone())
                .map(|_| ())
                .map_err(|e| argument_error(&check_id, e))
        }));
        entry.handler = Some(Box::new(move |ctx, value| {
            let args: A =
                serde_json::from_value(value).map_err(|e| argument_error(id.as_str(), e))?;
            handler(ctx, args)
        }));
        Ok(())
    }

    /// Whether [`Self::dispatch`] would accept `args` for `id` — the same
    /// deserialization, against the same concrete type `A` the handler was
    /// attached with, with **nothing executed**.
    ///
    /// This exists because a caller can commit to arguments long before the
    /// keypress that dispatches them: `Command::RebindKey` writes a
    /// `keymap.toml` binding whose `args` are fixed at rebind time, and 31
    /// of the 66 catalog commands cannot be dispatched with the
    /// `Value::Null` a bare chord supplies. Without this, such a binding
    /// was accepted, persisted, loaded cleanly, and only failed when the
    /// user pressed the key (group-3 review, REJECT 2).
    ///
    /// Answered by deserializing rather than by walking
    /// [`CommandMeta::args_schema`], for the reason in this module's docs —
    /// and because a schema shape cannot answer it: several args-taking
    /// types (`FileEditArgs`, `ViewOpenArgs`, `MultiRenameArgs`)
    /// deliberately deserialize from `null` so a bare `F3`/`F4`/`Ctrl+M`
    /// chord can dispatch them, which no comparison against `NoArgs`'s
    /// schema could tell apart from a command that truly needs a payload.
    ///
    /// # Errors
    /// [`CoreError::UnknownCommand`] for an unregistered id,
    /// [`CoreError::CommandNotWired`] when no handler is attached (there is
    /// no argument type to check against yet, and dispatching would fail
    /// anyway), [`CoreError::InvalidArguments`] when `args` does not fit.
    pub fn validate_args(&self, id: &str, args: &Value) -> Result<()> {
        let entry = self
            .entries
            .get(id)
            .ok_or_else(|| CoreError::UnknownCommand(id.to_string()))?;
        match &entry.arg_check {
            Some(check) => check(args),
            None => Err(CoreError::CommandNotWired(id.to_string())),
        }
    }

    /// Check binding captures separately from ordinary command arguments.
    /// Null preserves each command's existing argument-free binding contract.
    pub fn validate_binding_args(&self, id: &str, args: &Value) -> Result<()> {
        if args.is_null() {
            return self.validate_args(id, args);
        }
        let entry = self
            .entries
            .get(id)
            .ok_or_else(|| CoreError::UnknownCommand(id.into()))?;
        let invalid = |message: String| CoreError::InvalidArguments {
            id: id.into(),
            message,
        };
        if (id != "hotlist.go" && id != "user_command.run")
            || entry.meta.binding_args_schema.is_none()
        {
            let field = args
                .as_object()
                .and_then(|object| object.keys().next())
                .map(String::as_str)
                .unwrap_or("args");
            return Err(invalid(format!(
                "field `{field}` is not allowed in a binding"
            )));
        }
        if !args.is_object() {
            return Err(invalid(
                "field `id` requires a binding argument object".into(),
            ));
        }
        if id == "hotlist.go" {
            let parsed: quickthorn_api::FavoriteBindingArgs = serde_json::from_value(args.clone())
                .map_err(|error| invalid(format!("field `id`: {error}")))?;
            crate::favorites::validate_id(&parsed.id)
                .map_err(|error| invalid(format!("field `id`: {error}")))?;
        } else {
            let parsed: crate::command::UserCommandBindingArgs =
                serde_json::from_value(args.clone())
                    .map_err(|error| invalid(format!("field `id`: {error}")))?;
            crate::user_commands::validate_user_command_id(&parsed.id)
                .map_err(|error| invalid(format!("field `id`: {error}")))?;
        }
        self.validate_args(id, args)
    }

    /// Dispatch `id` with `args` against `ctx`.
    ///
    /// - Unregistered `id`: [`CoreError::UnknownCommand`], `ctx` untouched.
    /// - Registered but not yet [`Self::attach_handler`]-ed:
    ///   [`CoreError::CommandNotWired`], `ctx` untouched.
    /// - Registered with a handler whose argument type `args` doesn't fit:
    ///   [`CoreError::InvalidArguments`], `ctx` untouched — the handler
    ///   never runs.
    /// - Otherwise: the handler runs against `ctx` with the deserialized
    ///   arguments, and its `Result` is returned as-is.
    pub fn dispatch(&self, ctx: &mut C, id: &str, args: Value) -> Result<()> {
        let entry = self
            .entries
            .get(id)
            .ok_or_else(|| CoreError::UnknownCommand(id.to_string()))?;
        match &entry.handler {
            Some(handler) => handler(ctx, args),
            None => Err(CoreError::CommandNotWired(id.to_string())),
        }
    }

    /// Every registered command's metadata, sorted by id (Task 3.3).
    /// Handler presence is irrelevant here — enumeration is a
    /// metadata-level capability, which is what lets group 4 validate
    /// keymap bindings against this before any handler exists.
    pub fn enumerate(&self) -> Vec<&CommandMeta> {
        self.entries.values().map(|entry| &entry.meta).collect()
    }

    /// Fuzzy-match `query` against every registered command's id/title,
    /// ranked (Task 3.4). See [`super::fuzzy`] for the ranking rule.
    pub fn fuzzy_match(&self, query: &str) -> Vec<&CommandMeta> {
        fuzzy::rank(query, self.entries.values().map(|entry| &entry.meta))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::args::{NoArgs, PatternArgs};
    use crate::command::meta::Category;
    use serde_json::json;

    /// A minimal, GENUINE dispatch context standing in for group 5's
    /// `Workspace` — not a stub: its state really changes when a handler
    /// mutates it, and every test below asserts exactly that (per the
    /// group-3 brief: "a test context is not a stub, because nothing in
    /// production claims the capability yet").
    #[derive(Debug, Default, PartialEq, Eq)]
    struct TestContext {
        log: Vec<String>,
        filter: Option<String>,
    }

    fn ping_meta() -> CommandMeta {
        CommandMeta::new::<NoArgs>(
            CommandId::new("test.ping"),
            "Ping",
            Category::Navigation,
            Some("F1"),
        )
    }

    fn filter_meta() -> CommandMeta {
        CommandMeta::new::<PatternArgs>(
            CommandId::new("test.filter"),
            "Filter",
            Category::Navigation,
            None,
        )
    }

    #[test]
    fn dispatch_runs_the_attached_handler_and_mutates_context() {
        let mut registry = Registry::<TestContext>::new();
        registry.register_meta(ping_meta()).expect("register");
        registry
            .attach_handler::<NoArgs, _>(CommandId::new("test.ping"), |ctx, _args: NoArgs| {
                ctx.log.push("pinged".to_string());
                Ok(())
            })
            .expect("attach");

        let mut ctx = TestContext::default();
        registry
            .dispatch(&mut ctx, "test.ping", Value::Null)
            .expect("dispatch should succeed");

        assert_eq!(
            ctx.log,
            vec!["pinged".to_string()],
            "the effect must be observable in the context, not merely 'no error'"
        );
    }

    #[test]
    fn dispatch_with_valid_pattern_argument_reaches_handler_with_that_pattern() {
        let mut registry = Registry::<TestContext>::new();
        registry.register_meta(filter_meta()).expect("register");
        registry
            .attach_handler::<PatternArgs, _>(
                CommandId::new("test.filter"),
                |ctx, args: PatternArgs| {
                    ctx.filter = Some(args.pattern);
                    Ok(())
                },
            )
            .expect("attach");

        let mut ctx = TestContext::default();
        registry
            .dispatch(&mut ctx, "test.filter", json!({"pattern": "*.rs"}))
            .expect("dispatch should succeed");

        assert_eq!(ctx.filter.as_deref(), Some("*.rs"));
    }

    #[test]
    fn unknown_id_is_a_typed_error_with_no_side_effects() {
        let registry = Registry::<TestContext>::new();
        let mut ctx = TestContext::default();

        let err = registry
            .dispatch(&mut ctx, "nope.nope", Value::Null)
            .expect_err("an unregistered id must error");

        assert!(matches!(err, CoreError::UnknownCommand(id) if id == "nope.nope"));
        assert_eq!(
            ctx,
            TestContext::default(),
            "no side effects for an unknown id"
        );
    }

    #[test]
    fn wrong_typed_argument_is_rejected_before_the_handler_runs() {
        let mut registry = Registry::<TestContext>::new();
        registry.register_meta(ping_meta()).expect("register");
        registry
            .attach_handler::<NoArgs, _>(CommandId::new("test.ping"), |ctx, _args: NoArgs| {
                ctx.log.push("pinged".to_string());
                Ok(())
            })
            .expect("attach");

        let mut ctx = TestContext::default();
        let err = registry
            .dispatch(&mut ctx, "test.ping", json!({"unexpected": "field"}))
            .expect_err("an argument of the wrong shape must be rejected");

        assert!(matches!(err, CoreError::InvalidArguments { id, .. } if id == "test.ping"));
        assert!(
            ctx.log.is_empty(),
            "the handler must not run when arguments fail validation"
        );
    }

    #[test]
    fn registered_without_a_handler_reports_not_wired_without_side_effects() {
        let mut registry = Registry::<TestContext>::new();
        registry.register_meta(ping_meta()).expect("register");

        let mut ctx = TestContext::default();
        let err = registry
            .dispatch(&mut ctx, "test.ping", Value::Null)
            .expect_err("no handler has been attached yet");

        assert!(matches!(err, CoreError::CommandNotWired(id) if id == "test.ping"));
        assert_eq!(ctx, TestContext::default());
    }

    #[test]
    fn duplicate_registration_is_rejected() {
        let mut registry = Registry::<TestContext>::new();
        registry
            .register_meta(ping_meta())
            .expect("first registration succeeds");

        let err = registry
            .register_meta(ping_meta())
            .expect_err("a duplicate id must be rejected");
        assert!(matches!(err, CoreError::DuplicateCommand(id) if id == "test.ping"));
    }

    #[test]
    fn attach_handler_for_unregistered_id_is_rejected() {
        let mut registry = Registry::<TestContext>::new();

        let err = registry
            .attach_handler::<NoArgs, _>(CommandId::new("test.ping"), |_ctx, _args: NoArgs| Ok(()))
            .expect_err("a handler cannot attach before metadata exists");
        assert!(matches!(err, CoreError::UnknownCommand(id) if id == "test.ping"));
    }

    #[test]
    fn enumerate_reports_id_title_category_and_default_binding_sorted_by_id() {
        let mut registry = Registry::<TestContext>::new();
        registry.register_meta(filter_meta()).expect("register");
        registry.register_meta(ping_meta()).expect("register");

        let enumerated = registry.enumerate();
        let ids: Vec<&str> = enumerated.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["test.filter", "test.ping"],
            "enumeration must be sorted by id"
        );

        let ping = enumerated
            .iter()
            .find(|m| m.id.as_str() == "test.ping")
            .expect("test.ping present");
        assert_eq!(ping.title, "Ping");
        assert_eq!(ping.category, Category::Navigation);
        assert_eq!(ping.default_binding, Some("F1"));

        let filter = enumerated
            .iter()
            .find(|m| m.id.as_str() == "test.filter")
            .expect("test.filter present");
        assert_eq!(
            filter.default_binding, None,
            "unbound reports as None, not a placeholder string"
        );
    }

    #[test]
    fn fuzzy_match_delegates_to_the_registered_metadata() {
        let mut registry = Registry::<TestContext>::new();
        registry.register_meta(ping_meta()).expect("register");
        registry.register_meta(filter_meta()).expect("register");

        let results = registry.fuzzy_match("filt");
        let ids: Vec<&str> = results.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["test.filter"]);

        assert!(
            registry.fuzzy_match("zzz-no-match-zzz").is_empty(),
            "a non-matching query returns an empty result, not an error"
        );
    }
}
