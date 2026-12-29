use quickthorn_core::Chord;

#[test]
fn favorite_binding_meta_aliases_preserve_canonical_modifier_order() {
    for raw in ["Meta+H", "Cmd+H", "command+h"] {
        let chord = raw.parse::<Chord>().expect("Meta aliases must parse");
        assert_eq!(chord.to_string(), "Meta+H");
    }
    assert_eq!(
        "command+shift+alt+ctrl+F5"
            .parse::<Chord>()
            .expect("combined modifiers")
            .to_string(),
        "Ctrl+Alt+Shift+Meta+F5"
    );
    assert_eq!(
        "shift+alt+ctrl+F5"
            .parse::<Chord>()
            .expect("old modifiers")
            .to_string(),
        "Ctrl+Alt+Shift+F5"
    );
}
