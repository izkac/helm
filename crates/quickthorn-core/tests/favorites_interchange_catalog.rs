//! F9 commands remain discoverable metadata without reserving shortcuts.
use quickthorn_core::phase2a_commands;

#[test]
fn favorites_interchange_commands_are_typed_discoverable_and_unbound() {
    let catalog = phase2a_commands();
    for id in [
        "hotlist.import.preview",
        "hotlist.import.apply",
        "hotlist.import.cancel",
        "hotlist.export",
    ] {
        let meta = catalog
            .iter()
            .find(|meta| meta.id.as_str() == id)
            .unwrap_or_else(|| panic!("missing F9 command {id}"));
        assert!(
            meta.default_binding.is_none(),
            "{id} must not reserve a chord"
        );
        assert!(
            meta.args_schema.schema.object.is_some(),
            "{id} needs a typed object schema"
        );
    }
    let preview = catalog
        .iter()
        .find(|meta| meta.id.as_str() == "hotlist.import.preview")
        .expect("preview");
    let description = preview.description.unwrap_or_default().to_ascii_lowercase();
    let registry = quickthorn_core::build_registry().expect("production registry");
    for word in [
        "favorites",
        "bookmarks",
        "hotlist",
        "import",
        "total commander",
        "double commander",
        "quick access",
    ] {
        assert!(
            description.contains(word),
            "import search wording must include {word}"
        );
        assert!(
            registry
                .fuzzy_match(word)
                .iter()
                .any(|meta| meta.id.as_str() == "hotlist.import.preview"),
            "production palette must find import for {word}"
        );
    }
}
