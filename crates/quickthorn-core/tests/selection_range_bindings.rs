//! Default Shift-range bindings, catalog contracts, and user-override
//! precedence for keyboard range commands.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_core::{
    compose_keymap, default_keymap, load_keymap, phase2a_commands, Category, Keymap, Resolution,
};
use serde_json::json;

fn resolve(keymap: &Keymap, chord: &str) -> Resolution {
    let parsed = chord.parse().expect("test chord must parse");
    keymap.resolver().feed(parsed)
}

fn command(resolution: &Resolution) -> &str {
    match resolution {
        Resolution::Command { id, .. } => id,
        other => panic!("expected a command, got {other:?}"),
    }
}

fn args(resolution: &Resolution) -> &serde_json::Value {
    match resolution {
        Resolution::Command { args, .. } => args,
        other => panic!("expected a command, got {other:?}"),
    }
}

#[test]
fn default_map_binds_shift_navigation_to_range_commands() {
    let keymap = default_keymap().expect("default keymap loads");
    assert_eq!(command(&resolve(&keymap, "Shift+Up")), "select.range_up");
    assert_eq!(
        command(&resolve(&keymap, "Shift+Down")),
        "select.range_down"
    );
    assert_eq!(
        command(&resolve(&keymap, "Shift+Home")),
        "select.range_first"
    );
    assert_eq!(command(&resolve(&keymap, "Shift+End")), "select.range_last");
    assert_eq!(
        command(&resolve(&keymap, "Shift+PgUp")),
        "select.range_page_up"
    );
    assert_eq!(
        command(&resolve(&keymap, "Shift+PgDn")),
        "select.range_page_down"
    );
}

/// UX-13: Shift ranges keep existing Insert/Space marks (Total Commander),
/// so every shipped Shift chord sends `additive = true`.
#[test]
fn shift_variants_are_additive() {
    let keymap = default_keymap().expect("default keymap loads");
    for chord in [
        "Shift+Up",
        "Shift+Down",
        "Shift+Home",
        "Shift+End",
        "Shift+PgUp",
        "Shift+PgDn",
    ] {
        let resolution = resolve(&keymap, chord);
        assert_eq!(
            args(&resolution).get("additive"),
            Some(&json!(true)),
            "{chord} must send additive=true"
        );
    }
}

#[test]
fn ctrl_shift_variants_are_additive() {
    let keymap = default_keymap().expect("default keymap loads");
    for chord in [
        "Ctrl+Shift+Up",
        "Ctrl+Shift+Down",
        "Ctrl+Shift+Home",
        "Ctrl+Shift+End",
        "Ctrl+Shift+PgUp",
        "Ctrl+Shift+PgDn",
    ] {
        let resolution = resolve(&keymap, chord);
        assert_eq!(
            args(&resolution).get("additive"),
            Some(&json!(true)),
            "{chord} must send additive=true"
        );
    }
    assert_eq!(
        command(&resolve(&keymap, "Ctrl+Shift+Down")),
        "select.range_down"
    );
    assert_eq!(
        command(&resolve(&keymap, "Ctrl+Shift+PgDn")),
        "select.range_page_down"
    );
}

#[test]
fn existing_insert_space_pattern_and_select_all_bindings_remain() {
    let keymap = default_keymap().expect("default keymap loads");
    assert_eq!(command(&resolve(&keymap, "Insert")), "select.toggle");
    assert_eq!(command(&resolve(&keymap, "Space")), "select.toggle_size");
    assert_eq!(command(&resolve(&keymap, "Ctrl+A")), "select.all");
    assert_eq!(command(&resolve(&keymap, "Num +")), "select.pattern");
    assert_eq!(
        command(&resolve(&keymap, "Num -")),
        "select.pattern_deselect"
    );
    assert_eq!(command(&resolve(&keymap, "Num *")), "select.invert");
}

#[test]
fn range_commands_are_catalogued_with_additive_args() {
    let commands = phase2a_commands();
    for (id, binding, page) in [
        ("select.range_up", Some("Shift+Up"), false),
        ("select.range_down", Some("Shift+Down"), false),
        ("select.range_first", Some("Shift+Home"), false),
        ("select.range_last", Some("Shift+End"), false),
        ("select.range_page_up", Some("Shift+PgUp"), true),
        ("select.range_page_down", Some("Shift+PgDn"), true),
    ] {
        let meta = commands
            .iter()
            .find(|meta| meta.id.as_str() == id)
            .unwrap_or_else(|| panic!("{id} must be catalogued"));
        assert_eq!(meta.category, Category::Selection);
        assert_eq!(meta.default_binding, binding);
        let schema = serde_json::to_value(&meta.args_schema).expect("schema serializes");
        assert_eq!(schema["properties"]["additive"]["type"], "boolean");
        if page {
            assert_eq!(schema["properties"]["rows"]["type"], "integer");
        }
    }
}

#[test]
fn user_override_of_shift_down_wins_over_the_default_range_binding() {
    let catalog = phase2a_commands();
    let default = default_keymap().expect("default keymap loads");
    assert_eq!(
        command(&resolve(&default, "Shift+Down")),
        "select.range_down"
    );

    let override_toml = r#"
[[binding]]
chord = "Shift+Down"
command = "cursor.down"
"#;
    let user = load_keymap(override_toml, &catalog).expect("user overlay loads");
    let composed = compose_keymap(&default, None, None, &user);
    assert_eq!(
        command(&resolve(&composed, "Shift+Down")),
        "cursor.down",
        "a user override must keep winning over the new default range chord"
    );
    assert_eq!(
        command(&resolve(&composed, "Insert")),
        "select.toggle",
        "overriding Shift+Down must not disturb Insert"
    );
}
