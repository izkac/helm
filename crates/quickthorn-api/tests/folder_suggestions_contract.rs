//! Task 1.3: the suggestion wire types are part of the public schema.
#![allow(clippy::expect_used)]

use quickthorn_api::{
    ApiErrorKind, ClearSuggestionsOutcome, ExclusionPurgeOutcome, FolderSuggestionRecord,
    FolderSuggestionsStatus, FolderSuggestionsWindow, ForgetSuggestionOutcome, Query, QueryResult,
    SuggestionDecimal, SuggestionSettingsTransition,
};
use serde_json::json;

#[test]
fn suggestion_wire_types_round_trip() {
    let query = Query::FolderSuggestions { offset: 3, len: 50 };
    let encoded = serde_json::to_value(&query).expect("query encodes");
    assert_eq!(
        encoded.pointer("/FolderSuggestions/offset"),
        Some(&json!(3))
    );
    assert_eq!(encoded.pointer("/FolderSuggestions/len"), Some(&json!(50)));
    let decoded: Query = serde_json::from_value(encoded).expect("query decodes");
    assert_eq!(decoded, query);

    let status = FolderSuggestionsStatus::RecoveredFromCorruption {
        backup: "folder-suggestions.corrupt.toml".into(),
    };
    let status_json = serde_json::to_value(&status).expect("status encodes");
    assert_eq!(
        status_json.pointer("/kind"),
        Some(&json!("recovered_from_corruption"))
    );
    assert_eq!(
        status_json.pointer("/backup"),
        Some(&json!("folder-suggestions.corrupt.toml"))
    );
    assert_eq!(
        serde_json::from_value::<FolderSuggestionsStatus>(json!({"kind": "enabled"}))
            .expect("enabled"),
        FolderSuggestionsStatus::Enabled {}
    );
    assert!(
        serde_json::from_str::<FolderSuggestionsStatus>(r#"{"kind":"enabled","extra":1}"#).is_err()
    );
    assert_eq!(
        serde_json::to_value(FolderSuggestionsStatus::NotAttached {}).expect("not attached"),
        json!({"kind": "not_attached"})
    );
    assert_eq!(
        serde_json::from_value::<FolderSuggestionsStatus>(json!({"kind": "not_attached"}))
            .expect("not attached decodes"),
        FolderSuggestionsStatus::NotAttached {}
    );

    let forgotten = ForgetSuggestionOutcome::ForgottenAndExcluded;
    assert_eq!(
        serde_json::to_value(forgotten).expect("outcome"),
        json!("forgotten_and_excluded")
    );
    let cleared = ClearSuggestionsOutcome { removed: 137 };
    assert_eq!(
        serde_json::to_value(cleared).expect("clear"),
        json!({"removed": 137})
    );
    let transition = SuggestionSettingsTransition::Remaining {
        paths: vec!["folder-suggestions.toml".into()],
    };
    assert_eq!(
        serde_json::to_value(&transition)
            .expect("transition")
            .pointer("/paths/0"),
        Some(&json!("folder-suggestions.toml"))
    );
    assert_eq!(
        serde_json::to_value(ExclusionPurgeOutcome::Pending).expect("purge"),
        json!("pending")
    );

    let window = FolderSuggestionsWindow {
        records: vec![FolderSuggestionRecord {
            id: "recent:0000000000000001".into(),
            target: quickthorn_api::FavoriteTarget::Local {
                segments: vec![quickthorn_api::FavoritePathSegment::Text {
                    value: "projects".into(),
                }],
            },
            display_path: "/projects".into(),
            visits: SuggestionDecimal("12.43".into()),
            last_visit: "2026-09-29".into(),
            score: SuggestionDecimal("12.43".into()),
        }],
        total: 1,
        more: false,
        epoch: 3,
        status: FolderSuggestionsStatus::Enabled {},
    };
    let result = QueryResult::FolderSuggestions(window.clone());
    let decoded: QueryResult =
        serde_json::from_value(serde_json::to_value(&result).expect("result"))
            .expect("result decodes");
    assert_eq!(decoded, result);

    assert!(matches!(
        ApiErrorKind::SuggestionsInvalidPattern {
            entry: "**/x".into(),
        },
        ApiErrorKind::SuggestionsInvalidPattern { .. }
    ));
    let kinds = [
        serde_json::to_value(ApiErrorKind::SuggestionsInvalidPath).expect("path"),
        serde_json::to_value(ApiErrorKind::SuggestionsExclusionLimit { max: 64 }).expect("limit"),
        serde_json::to_value(ApiErrorKind::SuggestionsLockBusy).expect("busy"),
        serde_json::to_value(ApiErrorKind::SuggestionsStoreInactive).expect("inactive"),
        serde_json::to_value(ApiErrorKind::SuggestionsIo).expect("io"),
    ];
    assert!(kinds
        .iter()
        .any(|kind| kind == &json!("SuggestionsInvalidPath")));
    assert!(kinds
        .iter()
        .any(|kind| kind == &json!("SuggestionsLockBusy")));
    assert!(kinds
        .iter()
        .any(|kind| kind == &json!("SuggestionsStoreInactive")));
    assert!(kinds.iter().any(|kind| kind == &json!("SuggestionsIo")));
    assert_eq!(
        serde_json::to_value(ApiErrorKind::SuggestionsExclusionLimit { max: 64 })
            .expect("limit")
            .pointer("/SuggestionsExclusionLimit/max"),
        Some(&json!(64))
    );

    let source = quickthorn_api::FolderSearchSource::Suggested;
    assert_eq!(
        serde_json::to_value(source).expect("source"),
        json!("suggested")
    );
}
