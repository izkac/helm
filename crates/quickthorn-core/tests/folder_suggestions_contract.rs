//! Task 1.3: frozen suggestion constants, v1 file schema, command ids, and
//! fail-closed dispatch. Ranking, load/save and eligibility are later tasks.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use quickthorn_api::{
    ApiErrorKind, ClearSuggestionsArgs, Command, FolderSuggestionsStatus, ForgetSuggestionArgs,
    Query, QueryResult,
};
use quickthorn_core::suggestions::{
    SuggestionDay, SuggestionDocument, SuggestionFolder, SuggestionPath, CORRUPT_FILE_NAME,
    DEFAULT_OBSERVATION_WINDOW, EMPTY_VIEW_SECTION_SIZE, ENV_FILE, FILE_NAME, HALF_LIFE_DAYS,
    LOCK_FILE_NAME, LOCK_WAIT, MAX_ENCODED_PATH_BYTES, MAX_EXCLUSION_PATTERNS, MAX_FILE_BYTES,
    MAX_OBSERVATION_WINDOW, MAX_PATTERN_BYTES, RECHECK_INTERVAL, RECORD_CAP, SCHEMA_VERSION,
    SCORE_FLOOR, STORE_INACTIVE_REASON, VISIT_ROUNDING, VISIT_SATURATION, WRITE_DEBOUNCE,
    WRITE_FORCE_AFTER,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Category, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};

fn registry_and_keymap() -> (
    quickthorn_core::Registry<Workspace>,
    quickthorn_core::Keymap,
) {
    (
        build_registry().expect("registry"),
        default_keymap().expect("keymap"),
    )
}

fn workspace() -> Workspace {
    let vfs = Arc::new(FakeVfs::builder().dir("/projects").build());
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    Workspace::new(
        mounts,
        VPath::parse("/projects").expect("left"),
        VPath::parse("/projects").expect("right"),
    )
    .expect("workspace")
}

fn execute(
    ws: &mut Workspace,
    id: &str,
    args: Value,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    let command: Command =
        serde_json::from_value(json!({"Execute": {"id": id, "args": args}})).expect("wire command");
    let (registry, _) = registry_and_keymap();
    handle_command(ws, &registry, command)
}

fn local_path() -> Value {
    json!({
        "kind": "local",
        "segments": [{"kind": "text", "value": "projects"}]
    })
}

#[test]
fn suggestion_constants_match_the_frozen_spec() {
    assert_eq!(HALF_LIFE_DAYS, 7);
    assert_eq!(SCORE_FLOOR, 0.05);
    assert_eq!(RECORD_CAP, 500);
    assert_eq!(MAX_FILE_BYTES, 4 * 1024 * 1024);
    assert_eq!(MAX_ENCODED_PATH_BYTES, 4_096);
    assert_eq!(MAX_EXCLUSION_PATTERNS, 64);
    assert_eq!(MAX_PATTERN_BYTES, 512);
    assert_eq!(WRITE_DEBOUNCE, Duration::from_secs(5));
    assert_eq!(WRITE_FORCE_AFTER, Duration::from_secs(30));
    assert_eq!(RECHECK_INTERVAL, Duration::from_secs(30));
    assert_eq!(LOCK_WAIT, Duration::from_secs(2));
    assert_eq!(DEFAULT_OBSERVATION_WINDOW, 50);
    assert_eq!(MAX_OBSERVATION_WINDOW, 200);
    assert_eq!(EMPTY_VIEW_SECTION_SIZE, 5);
    assert_eq!(VISIT_SATURATION, 10_000);
    assert_eq!(VISIT_ROUNDING, 0.01);
    assert_eq!(SCHEMA_VERSION, 1);
    assert_eq!(FILE_NAME, "folder-suggestions.toml");
    assert_eq!(CORRUPT_FILE_NAME, "folder-suggestions.corrupt.toml");
    assert_eq!(LOCK_FILE_NAME, "folder-suggestions.toml.lock");
    assert_eq!(ENV_FILE, "QUICKTHORN_FOLDER_SUGGESTIONS_FILE");
    assert_eq!(
        STORE_INACTIVE_REASON,
        "folder suggestions store is inactive"
    );
}

#[test]
fn v1_document_round_trips_and_rejects_unknown_fields() {
    let source = r#"
version = 1
instance = "fs-7f3c9a1e"
epoch = 3

[[folder]]
visits = 12.43
last_visit = 2026-09-29

[folder.path]
kind = "local"

[[folder.path.segments]]
kind = "text"
value = "home"

[[folder.path.segments]]
kind = "native"
encoding = "windows-1252"
hex = "e9"
"#;
    let parsed: SuggestionDocument = toml::from_str(source).expect("v1 document parses");
    assert_eq!(parsed.version, SCHEMA_VERSION);
    assert_eq!(parsed.instance, "fs-7f3c9a1e");
    assert_eq!(parsed.epoch, 3);
    assert_eq!(parsed.folder.len(), 1);
    let folder = &parsed.folder[0];
    assert_eq!(format!("{:.2}", folder.visits), "12.43");
    assert_eq!(
        folder.last_visit,
        SuggestionDay {
            year: 2026,
            month: 9,
            day: 29,
        }
    );
    assert_eq!(
        folder.path,
        SuggestionPath::Local {
            segments: vec![
                quickthorn_api::FavoritePathSegment::Text {
                    value: "home".into(),
                },
                quickthorn_api::FavoritePathSegment::Native {
                    encoding: "windows-1252".into(),
                    hex: "e9".into(),
                },
            ],
        }
    );

    let encoded = toml::to_string(&parsed).expect("document encodes");
    let again: SuggestionDocument = toml::from_str(&encoded).expect("encoded document parses");
    assert_eq!(again.version, parsed.version);
    assert_eq!(again.instance, parsed.instance);
    assert_eq!(again.epoch, parsed.epoch);
    assert_eq!(again.folder.len(), parsed.folder.len());
    assert_eq!(again.folder[0].path, parsed.folder[0].path);
    assert_eq!(again.folder[0].last_visit, parsed.folder[0].last_visit);
    assert_eq!(
        format!("{:.2}", again.folder[0].visits),
        format!("{:.2}", parsed.folder[0].visits)
    );

    let unknown = "version = 1\ninstance = \"fs\"\nepoch = 0\nnote = \"extra\"\n";
    assert!(
        toml::from_str::<SuggestionDocument>(unknown).is_err(),
        "unknown document fields are refused"
    );
    let unknown_folder = r#"
version = 1
instance = "fs"
epoch = 0
[[folder]]
visits = 1
last_visit = 2026-01-02
note = "extra"
path = { kind = "local", segments = [{ kind = "text", value = "a" }] }
"#;
    assert!(
        toml::from_str::<SuggestionDocument>(unknown_folder).is_err(),
        "unknown folder fields are refused"
    );
    let remote = r#"
version = 1
instance = "fs"
epoch = 0
[[folder]]
visits = 1
last_visit = 2026-01-02
path = { kind = "saved_connection", connection_id = "c", relative_path = "docs" }
"#;
    assert!(
        toml::from_str::<SuggestionDocument>(remote).is_err(),
        "only a local path identity is stored"
    );
    let with_time = r#"
version = 1
instance = "fs"
epoch = 0
[[folder]]
visits = 1
last_visit = 2026-01-02T00:00:00Z
path = { kind = "local", segments = [{ kind = "text", value = "a" }] }
"#;
    assert!(
        toml::from_str::<SuggestionDocument>(with_time).is_err(),
        "last_visit is a local date, not a timestamp"
    );

    // The types above are the ones the parser uses; keep them referenced so a
    // later edit cannot drop a field without this test noticing.
    let _ = SuggestionFolder {
        path: folder.path.clone(),
        visits: folder.visits,
        last_visit: folder.last_visit,
    };
}

#[test]
fn suggestion_commands_are_unbound_hotlist_commands() {
    let (registry, keymap) = registry_and_keymap();
    for (id, title) in [
        ("folders.forget_suggestion", "Forget Suggested Folder"),
        ("folders.clear_suggestions", "Clear Folder Suggestions"),
    ] {
        let meta = registry
            .enumerate()
            .into_iter()
            .find(|meta| meta.id.as_str() == id)
            .unwrap_or_else(|| panic!("{id} must be catalogued"));
        assert_eq!(meta.title, title);
        assert_eq!(meta.category, Category::Hotlist);
        assert_eq!(meta.default_binding, None, "{id} has no default chord");
        assert_eq!(meta.unavailable_reason, Some(STORE_INACTIVE_REASON));
        assert!(
            keymap.bindings().all(|(_, binding)| binding.command != id),
            "{id} must not appear in the shipped keymap"
        );
    }

    let forget = registry
        .enumerate()
        .into_iter()
        .find(|meta| meta.id.as_str() == "folders.forget_suggestion")
        .expect("forget");
    let forget_schema = serde_json::to_value(&forget.args_schema).expect("forget schema");
    let properties = forget_schema
        .pointer("/properties")
        .and_then(Value::as_object)
        .expect("forget args are an object");
    assert!(properties.contains_key("path"), "{forget_schema}");
    assert!(properties.contains_key("exclude"), "{forget_schema}");
    let required = forget_schema
        .pointer("/required")
        .and_then(Value::as_array)
        .expect("path is required");
    assert!(required.iter().any(|item| item == "path"));
    assert!(!required.iter().any(|item| item == "exclude"));

    let clear = registry
        .enumerate()
        .into_iter()
        .find(|meta| meta.id.as_str() == "folders.clear_suggestions")
        .expect("clear");
    let clear_schema = serde_json::to_value(&clear.args_schema).expect("clear schema");
    assert_eq!(
        clear_schema.pointer("/type").and_then(Value::as_str),
        Some("object")
    );
    assert!(
        clear_schema
            .pointer("/properties")
            .and_then(Value::as_object)
            .is_none_or(|properties| properties.is_empty()),
        "clear takes no fields, got {clear_schema}"
    );

    for term in ["suggested", "frequent", "recent", "history", "forget"] {
        let hits: Vec<&str> = registry
            .fuzzy_match(term)
            .into_iter()
            .map(|meta| meta.id.as_str())
            .collect();
        assert!(
            hits.contains(&"folders.forget_suggestion"),
            "{term} must find forget, got {hits:?}"
        );
        assert!(
            hits.contains(&"folders.clear_suggestions"),
            "{term} must find clear, got {hits:?}"
        );
    }

    let listed = handle_query(
        None,
        &registry,
        &keymap,
        Query::Commands {
            query: Some("forget".into()),
        },
    )
    .expect("command list needs no workspace");
    let QueryResult::Commands(commands) = listed else {
        panic!("commands query");
    };
    let forget = commands
        .iter()
        .find(|command| command.id == "folders.forget_suggestion")
        .expect("forget is listed for 'forget'");
    assert_eq!(
        forget.unavailable_reason.as_deref(),
        Some(STORE_INACTIVE_REASON)
    );
    assert!(forget.bindings.is_empty());
}

#[test]
fn suggestion_commands_fail_closed() {
    let mut ws = workspace();
    let path = local_path();

    let forgotten = execute(
        &mut ws,
        "folders.forget_suggestion",
        json!({"path": path, "exclude": true}),
    )
    .expect_err("forget must not succeed");
    assert_eq!(forgotten.kind, ApiErrorKind::SuggestionsStoreInactive);
    assert!(forgotten.reason.contains(STORE_INACTIVE_REASON));

    let omitted = execute(&mut ws, "folders.forget_suggestion", json!({"path": path}))
        .expect_err("exclude is optional, and the command still must not succeed");
    assert_eq!(omitted.kind, ApiErrorKind::SuggestionsStoreInactive);

    let missing =
        execute(&mut ws, "folders.forget_suggestion", json!({})).expect_err("path is required");
    assert_eq!(missing.kind, ApiErrorKind::InvalidArguments);

    let extra = execute(
        &mut ws,
        "folders.forget_suggestion",
        json!({"path": path, "note": "no"}),
    )
    .expect_err("unknown argument");
    assert_eq!(extra.kind, ApiErrorKind::InvalidArguments);

    let cleared = execute(&mut ws, "folders.clear_suggestions", json!({}))
        .expect_err("clear must not succeed");
    assert_eq!(cleared.kind, ApiErrorKind::SuggestionsStoreInactive);

    let null_args = execute(&mut ws, "folders.clear_suggestions", Value::Null)
        .expect_err("clear takes an object, not null");
    assert_eq!(null_args.kind, ApiErrorKind::InvalidArguments);

    // The argument types are the ones the catalog deserializes.
    let _ = ForgetSuggestionArgs {
        path: quickthorn_api::FavoriteTarget::Local { segments: vec![] },
        exclude: None,
    };
    let _ = ClearSuggestionsArgs {};
}

#[test]
fn folder_suggestions_query_fails_closed() {
    let (registry, keymap) = registry_and_keymap();
    let missing = handle_query(
        None,
        &registry,
        &keymap,
        Query::FolderSuggestions { offset: 0, len: 50 },
    )
    .expect_err("the observation needs a workspace");
    assert_eq!(missing.kind, ApiErrorKind::NoWorkspace);

    let mut ws = workspace();
    let oversized = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::FolderSuggestions {
            offset: 0,
            len: 1_000,
        },
    )
    .expect_err("a window over 200 is refused");
    assert_eq!(
        oversized.kind,
        ApiErrorKind::WindowLenExceeded {
            requested: 1_000,
            max: MAX_OBSERVATION_WINDOW,
        }
    );

    let page = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::FolderSuggestions {
            offset: 0,
            len: MAX_OBSERVATION_WINDOW,
        },
    )
    .expect("an in-range window answers");
    let QueryResult::FolderSuggestions(page) = page else {
        panic!("folder suggestions result");
    };
    // No store is attached. InactiveBackupFailed would claim a backup failed.
    assert_eq!(page.status, FolderSuggestionsStatus::NotAttached {});
    assert_eq!(
        serde_json::to_value(&page.status).expect("status encodes"),
        json!({"kind": "not_attached"})
    );
    assert!(!matches!(
        page.status,
        FolderSuggestionsStatus::Enabled {}
            | FolderSuggestionsStatus::DisabledBySetting {}
            | FolderSuggestionsStatus::InactiveNewerVersion {}
            | FolderSuggestionsStatus::InactiveBackupFailed {}
            | FolderSuggestionsStatus::RecoveredFromCorruption { .. }
    ));
    assert!(page.records.is_empty());
    assert_eq!(page.total, 0);
    assert!(!page.more);
    assert_eq!(page.epoch, 0);
}
