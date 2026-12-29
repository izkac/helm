//! Project-places task 9.1: the checked example uses the real core parser.

use quickthorn_api::{
    PROJECT_PLACES_MAX_ENTRIES, PROJECT_PLACES_MAX_FILE_BYTES, PROJECT_PLACES_VERSION,
};
use quickthorn_core::project_places::parse_places;

#[test]
fn checked_project_places_example_accepts_root_relative_and_grouped_targets() {
    let bytes = include_bytes!("../places.toml.example");
    assert!(bytes.len() <= PROJECT_PLACES_MAX_FILE_BYTES);

    let document = parse_places(bytes).expect("checked project places example must stay valid");
    assert_eq!(document.version, PROJECT_PLACES_VERSION);
    assert!(document.place.len() <= PROJECT_PLACES_MAX_ENTRIES);

    for (label, target, group) in [
        ("Project root", ".", None),
        ("Docs", "docs", None),
        ("Release build", "target/release", Some("Build")),
    ] {
        assert!(
            document.place.iter().any(|place| {
                place.label == label && place.target == target && place.group.as_deref() == group
            }),
            "checked example must retain {label:?}: target {target:?}, group {group:?}"
        );
    }
}
