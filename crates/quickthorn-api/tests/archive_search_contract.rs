#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_api::{
    FindContentMode, FindCoverage, FindCriteriaDraft, FindHidden, FindNameMode, FindNameTarget,
    FindQueryInfo, FindQueryTarget, FindQueryText, FindScope, FindSkipReason,
    FIND_ARCHIVE_DEPTH_DEFAULT, FIND_ARCHIVE_DEPTH_MAX, FIND_ARCHIVE_MAX_EXPANSION_RATIO,
    FIND_ARCHIVE_MEMBER_SCAN_LIMIT_BYTES, FIND_ARCHIVE_SCAN_LIMIT_BYTES,
};

#[test]
fn archive_search_constants_have_documented_bounds() {
    assert_eq!(FIND_ARCHIVE_DEPTH_DEFAULT, 2);
    const {
        assert!(FIND_ARCHIVE_DEPTH_MAX >= FIND_ARCHIVE_DEPTH_DEFAULT);
        assert!(FIND_ARCHIVE_MAX_EXPANSION_RATIO >= 10);
    }
    assert_eq!(FIND_ARCHIVE_MEMBER_SCAN_LIMIT_BYTES, 16 * 1024 * 1024);
    assert_eq!(FIND_ARCHIVE_SCAN_LIMIT_BYTES, 128 * 1024 * 1024);
}

#[test]
fn find_coverage_defaults_archive_counters_and_deserializes_legacy_json() {
    let default = FindCoverage::default();
    assert_eq!(default.archives_inspected, 0);
    assert_eq!(default.skipped_archives_encrypted, 0);
    assert_eq!(default.skipped_archives_corrupt, 0);
    assert_eq!(default.skipped_archives_truncated, 0);

    let legacy: FindCoverage =
        serde_json::from_str(r#"{"complete":true,"roots":[]}"#).expect("legacy coverage");
    assert_eq!(legacy.archives_inspected, 0);
    assert_eq!(legacy.skipped_archives_encrypted, 0);
    assert_eq!(legacy.skipped_archives_corrupt, 0);
    assert_eq!(legacy.skipped_archives_truncated, 0);
    assert!(legacy.complete);
}

#[test]
fn find_skip_reason_serializes_archive_variants_in_snake_case() {
    let cases = [
        (FindSkipReason::ArchiveEncrypted, "\"archive_encrypted\""),
        (FindSkipReason::ArchiveCorrupt, "\"archive_corrupt\""),
        (FindSkipReason::ArchiveTruncated, "\"archive_truncated\""),
    ];
    for (variant, expected) in cases {
        let json = serde_json::to_string(&variant).expect("serialize");
        assert_eq!(json, expected);
        let parsed: FindSkipReason = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, variant);
    }
}

#[test]
fn find_criteria_draft_and_query_info_default_and_round_trip_archive_fields() {
    let legacy_draft = serde_json::json!({
        "scope": "current_pane",
        "name": "*.toml",
        "name_mode": "text",
        "name_target": "name",
        "name_match_case": false,
        "content_mode": "contains",
        "content_match_case": false,
        "content_whole_word": false,
        "target": "all",
        "hidden": "include"
    });
    let parsed_draft: FindCriteriaDraft =
        serde_json::from_value(legacy_draft).expect("legacy draft");
    assert!(!parsed_draft.search_archives);
    assert_eq!(parsed_draft.max_archive_depth, FIND_ARCHIVE_DEPTH_DEFAULT);

    let mut enabled_draft = FindCriteriaDraft {
        skip_git_ignored: false,
        index: None,
        scope: FindScope::CurrentPane,
        roots: Vec::new(),
        name: "*.toml".into(),
        name_mode: FindNameMode::Text,
        name_target: FindNameTarget::Name,
        name_match_case: false,
        content: Some("port = 8080".into()),
        content_mode: FindContentMode::Contains,
        content_match_case: false,
        content_whole_word: false,
        target: FindQueryTarget::All,
        extension_groups: Vec::new(),
        size_min: None,
        size_max: None,
        modified: None,
        hidden: FindHidden::Include,
        max_depth: None,
        exclude_files: Vec::new(),
        exclude_folders: Vec::new(),
        search_archives: true,
        max_archive_depth: 3,
    };
    let encoded = serde_json::to_string(&enabled_draft).expect("encode draft");
    let decoded: FindCriteriaDraft = serde_json::from_str(&encoded).expect("decode draft");
    assert!(decoded.search_archives);
    assert_eq!(decoded.max_archive_depth, 3);
    enabled_draft.search_archives = false;
    assert_ne!(decoded, enabled_draft);

    let info = FindQueryInfo {
        skip_git_ignored: false,
        index: quickthorn_api::FindIndexMode::Off,
        root: FindQueryText::bounded("/"),
        name: FindQueryText::bounded("*.toml"),
        content: None,
        match_case: false,
        regex: false,
        whole_words: false,
        target: FindQueryTarget::All,
        size_min: None,
        size_max: None,
        modified_within_days: None,
        max_depth: None,
        scope: FindScope::CurrentPane,
        roots: Vec::new(),
        name_mode: FindNameMode::Text,
        name_target: FindNameTarget::Name,
        name_match_case: false,
        content_mode: FindContentMode::Contains,
        content_match_case: false,
        content_whole_word: false,
        extension_groups: Vec::new(),
        modified: None,
        hidden: FindHidden::Include,
        exclude_files: Vec::new(),
        exclude_folders: Vec::new(),
        search_archives: true,
        max_archive_depth: 4,
    };
    let info_json = serde_json::to_string(&info).expect("encode info");
    let info_back: FindQueryInfo = serde_json::from_str(&info_json).expect("decode info");
    assert!(info_back.search_archives);
    assert_eq!(info_back.max_archive_depth, 4);
}
