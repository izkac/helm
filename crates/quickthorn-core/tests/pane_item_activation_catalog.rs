//! Catalog default bindings after pane-item activation rebound Enter.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_core::phase2a_commands;

fn meta(id: &str) -> quickthorn_core::CommandMeta {
    phase2a_commands()
        .into_iter()
        .find(|m| m.id.as_str() == id)
        .unwrap_or_else(|| panic!("{id} must be catalogued"))
}

#[test]
fn file_activate_default_binding_is_enter_and_nav_enter_is_ctrl_pgdn() {
    let activate = meta("file.activate");
    let nav_enter = meta("nav.enter");
    assert_eq!(activate.default_binding, Some("Enter"));
    assert_eq!(nav_enter.default_binding, Some("Ctrl+PgDn"));
    assert_ne!(
        activate.default_binding, nav_enter.default_binding,
        "catalog must not advertise the same representative chord for both commands"
    );
}

#[test]
fn view_open_and_file_edit_keep_f3_and_f4() {
    assert_eq!(meta("view.open").default_binding, Some("F3"));
    assert_eq!(meta("file.edit").default_binding, Some("F4"));
}
