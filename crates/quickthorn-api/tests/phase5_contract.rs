#![allow(clippy::expect_used)]
use quickthorn_api::{ConflictDecisions, PaneChromeSnapshot};

#[test]
fn phase5_legacy_optional_observations_do_not_invent_conditional_support() {
    let old_choices = r#"{"overwrite":"Available","skip":"Available","rename":"Available","fail":"Available","supplied_name":"Available"}"#;
    let choices: ConflictDecisions = serde_json::from_str(old_choices).expect("legacy choices");
    assert_eq!(choices.overwrite_older, None);
    assert_eq!(
        serde_json::to_value(choices)
            .expect("serialize")
            .get("overwrite_older"),
        None
    );
    let old_chrome = r#"{"path":"/fixture","breadcrumbs":[],"provider_kind":"Virtual","provider_label":"Fixture","sort_key":"Name","sort_direction":"Asc","filter":null}"#;
    let chrome: PaneChromeSnapshot = serde_json::from_str(old_chrome).expect("legacy chrome");
    assert_eq!(chrome.source_id, None);
    assert_eq!(
        serde_json::to_value(chrome)
            .expect("serialize")
            .get("source_id"),
        None
    );
}
