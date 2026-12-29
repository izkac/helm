use super::{parse_settings_bool, parse_suggestion_exclusions_value};
use quickthorn_core::suggestions::{MAX_EXCLUSION_PATTERNS, MAX_PATTERN_BYTES};

#[test]
fn suggestion_exclusions_parse_a_json_array_of_patterns() {
    let parsed =
        parse_suggestion_exclusions_value(r#"["/secret/**","**/tmp"]"#).expect("two patterns");
    assert_eq!(parsed, vec!["/secret/**".to_owned(), "**/tmp".to_owned()]);
}

#[test]
fn suggestion_exclusions_refuse_a_string_and_name_the_key() {
    let err = parse_suggestion_exclusions_value(r#""/secret/**""#).expect_err("string");
    let text = err.to_string();
    assert!(
        text.contains("navigation.suggestion_exclusions"),
        "error must name the key, got {text}"
    );
}

#[test]
fn suggestion_exclusions_refuse_an_overlong_pattern() {
    let pattern = format!("/{}", "x".repeat(MAX_PATTERN_BYTES));
    let value = serde_json::to_string(&vec![pattern.clone()]).expect("json");
    let err = parse_suggestion_exclusions_value(&value).expect_err("overlong");
    let text = err.to_string();
    assert!(
        text.contains(&pattern),
        "error must name the entry, got {text}"
    );
    assert!(text.contains("navigation.suggestion_exclusions"), "{text}");
}

#[test]
fn suggestion_exclusions_refuse_too_many_patterns() {
    let patterns: Vec<String> = (0..=MAX_EXCLUSION_PATTERNS)
        .map(|index| format!("/p{index}"))
        .collect();
    let value = serde_json::to_string(&patterns).expect("json");
    let err = parse_suggestion_exclusions_value(&value).expect_err("too many");
    let text = err.to_string();
    assert!(
        text.contains(&MAX_EXCLUSION_PATTERNS.to_string()),
        "error must name the cap, got {text}"
    );
    assert!(text.contains("navigation.suggestion_exclusions"), "{text}");
}

#[test]
fn suggestion_exclusions_refuse_an_invalid_pattern() {
    let err = parse_suggestion_exclusions_value(r#"["not-absolute"]"#).expect_err("relative");
    let text = err.to_string();
    assert!(
        text.contains("not-absolute"),
        "error must name the entry, got {text}"
    );
    assert!(text.contains("navigation.suggestion_exclusions"), "{text}");
}

#[test]
fn suggestion_bool_fields_parse_true_and_false() {
    for field in [
        "navigation.folder_suggestions",
        "navigation.suggest_network_folders",
        "navigation.suggest_removable_folders",
    ] {
        assert!(parse_settings_bool(field, "true").expect("true"));
        assert!(!parse_settings_bool(field, "false").expect("false"));
        let err = parse_settings_bool(field, "yes").expect_err("token");
        assert!(
            err.to_string().contains(field),
            "refusal must name {field}, got {err}"
        );
    }
}
