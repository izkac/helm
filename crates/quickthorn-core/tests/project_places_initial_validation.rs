//! Project-places task 1.2: intended parser contract, absent before task 3.1.
//!
//! A missing parser is API-absence evidence, not proof of semantic rejection.
//! Task 3.2 must execute these comparisons against the real parser.

use quickthorn_core::project_places::parse_places;

#[test]
fn project_places_parser_accepts_root_relative_targets_and_rejects_parent_escape() {
    let document = |target: &str| {
        format!("version = 1\n\n[[place]]\nlabel = \"Destination\"\ntarget = \"{target}\"\n")
    };
    for target in [".", "docs"] {
        assert!(
            parse_places(document(target).as_bytes()).is_ok(),
            "literal project-root target {target:?} must be valid"
        );
    }
    for target in ["../secrets", "docs/../../etc"] {
        assert!(
            parse_places(document(target).as_bytes()).is_err(),
            "project-places must reject parent escape {target:?}"
        );
    }
}
