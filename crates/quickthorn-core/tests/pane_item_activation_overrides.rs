//! User overrides and F3/F4 stay authoritative after Enter rebound.
#![allow(clippy::expect_used, clippy::panic)]

use std::str::FromStr;

use quickthorn_core::{
    compose_keymap, default_keymap, load_keymap, phase2a_commands, Chord, Resolution,
};

fn resolve(keymap: &quickthorn_core::Keymap, chord_text: &str) -> Resolution {
    let chord = Chord::from_str(chord_text).expect("test chord text must parse");
    keymap.resolver().feed(chord)
}

fn command_id(resolution: &Resolution) -> &str {
    match resolution {
        Resolution::Command { id, .. } => id,
        other => panic!("expected a bound command, got {other:?}"),
    }
}

#[test]
fn user_override_can_rebind_enter_back_to_nav_enter() {
    let default = default_keymap().expect("load shipped map");
    let shipped = resolve(&default, "Enter");
    let shipped_enter = command_id(&shipped);
    assert_eq!(shipped_enter, "file.activate");

    let user = load_keymap(
        "[[binding]]\nchord = \"Enter\"\ncommand = \"nav.enter\"\n",
        &phase2a_commands(),
    )
    .expect("user overlay loads");
    let composed = compose_keymap(&default, None, None, &user);
    assert_eq!(command_id(&resolve(&composed, "Enter")), "nav.enter");
    assert_eq!(command_id(&resolve(&composed, "Ctrl+PgDn")), "nav.enter");
    assert_ne!(
        shipped_enter,
        command_id(&resolve(&composed, "Enter")),
        "the user overlay must change what Enter resolves to"
    );
}

#[test]
fn f3_and_f4_stay_view_open_and_file_edit() {
    let keymap = default_keymap().expect("load");
    assert_eq!(command_id(&resolve(&keymap, "F3")), "view.open");
    assert_eq!(command_id(&resolve(&keymap, "F4")), "file.edit");
}
