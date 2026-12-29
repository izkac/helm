#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiErrorKind, Command, Query, QueryResult, ViewSearchPhase};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, PaneSide, Registry, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};

fn path(raw: &str) -> VPath {
    VPath::parse(raw).expect("valid fixture path")
}

fn workspace(vfs: FakeVfs) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    let ws = Workspace::new(mounts, path("/"), path("/")).expect("workspace opens");
    for side in [PaneSide::Left, PaneSide::Right] {
        let deadline = Instant::now() + Duration::from_secs(5);
        let session = ws
            .column(side)
            .active()
            .file()
            .expect("file fixture")
            .session();
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete(), "fixture listing completes");
    }
    ws
}

fn execute(
    ws: &mut Workspace,
    registry: &Registry<Workspace>,
    id: &str,
    args: Value,
) -> Result<(), quickthorn_api::ApiError> {
    handle_command(
        ws,
        registry,
        Command::Execute {
            binding_chord: None,
            id: id.into(),
            args,
        },
    )
    .map(|_| ())
}

fn query_view(
    ws: &mut Workspace,
    registry: &Registry<Workspace>,
    quick: bool,
) -> quickthorn_api::ViewResult {
    let keymap = default_keymap().expect("default keymap");
    let query = if quick {
        Query::QuickView { offset: 0, len: 8 }
    } else {
        Query::View { offset: 0, len: 8 }
    };
    match handle_query(Some(ws), registry, &keymap, query).expect("viewer query succeeds") {
        QueryResult::View(view) => view,
        other => panic!("expected viewer result, got {other:?}"),
    }
}

fn wait_for_phase(
    ws: &mut Workspace,
    registry: &Registry<Workspace>,
    quick: bool,
    phase: ViewSearchPhase,
) -> quickthorn_api::ViewResult {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let view = query_view(ws, registry, quick);
        if view.search.as_ref().map(|search| search.phase) == Some(phase) {
            return view;
        }
        assert!(Instant::now() < deadline, "viewer search did not settle");
        std::thread::yield_now();
    }
}

fn text_workspace() -> (Workspace, Registry<Workspace>) {
    let vfs = FakeVfs::builder()
        .dir("/")
        .file_with_content("/full.txt", "first full-hit\nsecond full-hit\nthird\n")
        .file_with_content("/quick.txt", "first quick-hit\nsecond quick-hit\nthird\n")
        .build();
    let mut ws = workspace(vfs);
    let registry = build_registry().expect("registry builds");
    execute(
        &mut ws,
        &registry,
        "view.open",
        json!({"path": "/full.txt", "mode": "text"}),
    )
    .expect("F3 viewer opens");

    let listing = ws
        .column(ws.active_side())
        .active()
        .file()
        .expect("file fixture")
        .query_window(0, u32::MAX);
    let quick_index = listing
        .rows
        .iter()
        .position(|row| row.name == "quick.txt")
        .expect("quick.txt is listed") as u64;
    ws.cursor_to(quick_index).expect("cursor targets quick.txt");
    execute(&mut ws, &registry, "view.quick_toggle", Value::Null).expect("quick view opens");
    (ws, registry)
}

#[test]
fn viewer_search_contract_registry_enumerates_and_fuzzy_finds_all_commands() {
    let registry = build_registry().expect("registry builds");
    let keymap = default_keymap().expect("default keymap");
    let ids = [
        "view.search",
        "view.search_next",
        "view.search_previous",
        "view.search_clear",
        "view.goto_line",
        "view.quick_search_open",
    ];
    let enumerated: Vec<_> = registry
        .enumerate()
        .into_iter()
        .map(|meta| meta.id.as_str())
        .collect();

    for id in ids {
        assert!(enumerated.contains(&id), "{id} is registered");
        assert!(
            registry
                .fuzzy_match(id)
                .iter()
                .any(|meta| meta.id.as_str() == id),
            "{id} is fuzzy-discoverable"
        );
        let fuzzy = handle_query(
            None,
            &registry,
            &keymap,
            Query::Commands {
                query: Some(id.into()),
            },
        )
        .expect("fuzzy command query crosses the API boundary");
        let QueryResult::Commands(found) = fuzzy else {
            panic!("expected command enumeration result")
        };
        assert!(
            found.iter().any(|command| command.id == id),
            "{id} crosses fuzzy Query::Commands"
        );
    }

    let search = registry
        .enumerate()
        .into_iter()
        .find(|meta| meta.id.as_str() == "view.search")
        .expect("search metadata");
    let schema = serde_json::to_value(&search.args_schema).expect("schema serializes");
    assert_eq!(
        schema.pointer("/properties/target/allOf/0/$ref"),
        Some(&json!("#/definitions/ViewTarget"))
    );
    assert_eq!(
        schema.pointer("/definitions/ViewTarget/oneOf/0/enum/0"),
        Some(&json!("view"))
    );
    assert_eq!(
        schema.pointer("/definitions/ViewTarget/oneOf/1/enum/0"),
        Some(&json!("quick-view"))
    );
    assert!(
        schema.pointer("/properties/needle").is_some(),
        "search schema exposes the needle"
    );
}

#[test]
fn viewer_search_contract_dispatch_routes_and_changes_each_target_state() {
    let (mut ws, registry) = text_workspace();

    execute(
        &mut ws,
        &registry,
        "view.search",
        json!({"needle": "full-hit"}),
    )
    .expect("omitted target searches F3 viewer");
    let first = wait_for_phase(&mut ws, &registry, false, ViewSearchPhase::Found);
    let first_search = first.search.expect("F3 search state");
    assert_eq!(first_search.criteria.needle, "full-hit");
    assert_eq!(
        first_search.active_match.as_ref().map(|hit| hit.line),
        Some(0)
    );

    execute(
        &mut ws,
        &registry,
        "view.search",
        json!({"target": "quick-view", "needle": "quick-hit"}),
    )
    .expect("explicit target searches quick view");
    let quick = wait_for_phase(&mut ws, &registry, true, ViewSearchPhase::Found);
    assert_eq!(
        quick
            .search
            .as_ref()
            .map(|search| search.criteria.needle.as_str()),
        Some("quick-hit")
    );
    assert_eq!(
        query_view(&mut ws, &registry, false)
            .search
            .as_ref()
            .map(|search| search.criteria.needle.as_str()),
        Some("full-hit"),
        "quick-view search must not replace F3 state"
    );

    execute(&mut ws, &registry, "view.search_next", Value::Null)
        .expect("bare search next defaults to F3");
    let next = wait_for_phase(&mut ws, &registry, false, ViewSearchPhase::Found);
    assert_eq!(
        next.search
            .as_ref()
            .and_then(|s| s.active_match.as_ref())
            .map(|m| m.line),
        Some(1)
    );
    assert!(next.search.as_ref().map(|s| s.generation).unwrap_or(0) > first_search.generation);

    execute(&mut ws, &registry, "view.search_previous", Value::Null)
        .expect("bare search previous defaults to F3");
    let previous = wait_for_phase(&mut ws, &registry, false, ViewSearchPhase::Found);
    assert_eq!(
        previous
            .search
            .as_ref()
            .and_then(|s| s.active_match.as_ref())
            .map(|m| m.line),
        Some(0)
    );

    execute(
        &mut ws,
        &registry,
        "view.goto_line",
        json!({"target": "quick-view", "line": 3}),
    )
    .expect("quick-view goto-line");
    let quick_after_goto = query_view(&mut ws, &registry, true);
    assert_eq!(
        quick_after_goto
            .navigation
            .as_ref()
            .map(|nav| nav.target_line),
        Some(2),
        "one-based command publishes a zero-based navigation target"
    );

    execute(&mut ws, &registry, "view.search_clear", Value::Null)
        .expect("bare search clear defaults to F3");
    assert!(query_view(&mut ws, &registry, false).search.is_none());
    assert!(
        query_view(&mut ws, &registry, true).search.is_some(),
        "clearing F3 must not clear quick-view search"
    );
}

#[test]
fn viewer_search_review_dispatch_wraps_next_and_previous_only_when_requested() {
    let (mut ws, registry) = text_workspace();
    for id in ["view.search_next", "view.search_previous"] {
        let command = registry
            .enumerate()
            .into_iter()
            .find(|command| command.id.as_str() == id)
            .expect("navigation command metadata");
        let schema = serde_json::to_value(&command.args_schema).expect("schema serializes");
        assert!(
            schema.pointer("/properties/wrap").is_some(),
            "{id} schema must expose the typed wrap flag"
        );
    }

    execute(
        &mut ws,
        &registry,
        "view.search",
        json!({"needle": "full-hit"}),
    )
    .expect("initial search starts");
    wait_for_phase(&mut ws, &registry, false, ViewSearchPhase::Found);

    execute(
        &mut ws,
        &registry,
        "view.search_previous",
        json!({"wrap": true}),
    )
    .expect("previous accepts wrap");
    let previous = wait_for_phase(&mut ws, &registry, false, ViewSearchPhase::Found);
    let previous_search = previous.search.expect("previous search state");
    assert!(
        previous_search.wrapped,
        "previous crosses the start boundary"
    );
    assert_eq!(
        previous_search.active_match.map(|found| found.line),
        Some(1),
        "wrapped previous lands on the last fixture match"
    );

    execute(
        &mut ws,
        &registry,
        "view.search_next",
        json!({"wrap": true}),
    )
    .expect("next accepts wrap");
    let next = wait_for_phase(&mut ws, &registry, false, ViewSearchPhase::Found);
    let next_search = next.search.expect("next search state");
    assert!(next_search.wrapped, "next crosses the end boundary");
    assert_eq!(
        next_search.active_match.map(|found| found.line),
        Some(0),
        "wrapped next lands on the first fixture match"
    );

    execute(&mut ws, &registry, "view.search_next", Value::Null)
        .expect("bare next remains valid and defaults wrap=false");
    let unwrapped = wait_for_phase(&mut ws, &registry, false, ViewSearchPhase::Found);
    assert!(!unwrapped.search.expect("unwrapped state").wrapped);
}

#[test]
fn viewer_search_contract_bad_args_and_targets_fail_without_starting_search() {
    let (mut ws, registry) = text_workspace();

    for needle in ["", "two\nlines"] {
        let error = execute(&mut ws, &registry, "view.search", json!({"needle": needle}))
            .expect_err("invalid criteria fail");
        assert_eq!(error.kind, ApiErrorKind::InvalidViewerSearchNeedle);
        assert!(query_view(&mut ws, &registry, false).search.is_none());
    }

    let unknown = execute(
        &mut ws,
        &registry,
        "view.search",
        json!({"target": "preview", "needle": "x"}),
    )
    .expect_err("unknown target fails argument validation");
    assert_eq!(unknown.kind, ApiErrorKind::InvalidArguments);
    assert!(query_view(&mut ws, &registry, false).search.is_none());

    let no_criteria = execute(&mut ws, &registry, "view.search_next", json!({}))
        .expect_err("next without criteria is refused");
    assert_eq!(no_criteria.kind, ApiErrorKind::NoViewerSearchCriteria);

    let bad_line = execute(&mut ws, &registry, "view.goto_line", json!({"line": 99}))
        .expect_err("past-EOF line is refused");
    assert_eq!(bad_line.kind, ApiErrorKind::ViewerLineOutOfRange);

    let worker_start =
        quickthorn_api::ApiError::from(quickthorn_core::CoreError::ViewerSearchWorkerStart {
            reason: "injected thread refusal".into(),
        });
    assert_eq!(worker_start.kind, ApiErrorKind::ViewerSearchWorkerStart);
}

#[test]
fn viewer_regex_typed_refusals_preserve_the_landed_match() {
    let (mut ws, registry) = text_workspace();
    execute(
        &mut ws,
        &registry,
        "view.search",
        json!({"needle": "full-hit", "anchor_line": 1}),
    )
    .expect("literal search starts on second line");
    let before = wait_for_phase(&mut ws, &registry, false, ViewSearchPhase::Found);

    for pattern in [
        "[unclosed".to_owned(),
        "a".repeat(4097),
        "\\w{99999}".to_owned(),
    ] {
        let error = execute(
            &mut ws,
            &registry,
            "view.search",
            json!({"needle": pattern, "regex": true}),
        )
        .expect_err("unusable regex is refused immediately");
        assert_eq!(
            serde_json::to_value(error.kind).expect("error kind"),
            "InvalidViewerRegex"
        );
        let after = query_view(&mut ws, &registry, false);
        assert_eq!(before.search, after.search);
        assert_eq!(before.navigation, after.navigation);
    }
}

#[test]
fn viewer_search_contract_quick_search_open_validates_live_text_target() {
    let registry = build_registry().expect("registry builds");
    let mut disabled = workspace(
        FakeVfs::builder()
            .dir("/")
            .file_with_content("/notes.txt", "text")
            .build(),
    );
    let error = execute(
        &mut disabled,
        &registry,
        "view.quick_search_open",
        Value::Null,
    )
    .expect_err("disabled quick view is refused");
    assert_eq!(error.kind, ApiErrorKind::QuickViewDisabled);

    let mut missing = workspace(FakeVfs::builder().dir("/").dir("/folder").build());
    missing.cursor_to(0).expect("cursor on folder");
    execute(&mut missing, &registry, "view.quick_toggle", Value::Null)
        .expect("quick view remains enabled on a directory");
    let error = execute(
        &mut missing,
        &registry,
        "view.quick_search_open",
        Value::Null,
    )
    .expect_err("enabled quick view without a file session is refused");
    assert_eq!(error.kind, ApiErrorKind::NoViewerSession);

    disabled.cursor_to(0).expect("cursor on notes.txt");
    execute(&mut disabled, &registry, "view.quick_toggle", Value::Null).expect("enable quick view");
    execute(
        &mut disabled,
        &registry,
        "view.quick_search_open",
        Value::Null,
    )
    .expect("text quick-view target validates");

    let mut unsupported = workspace(
        FakeVfs::builder()
            .dir("/")
            .file_with_content("/raw.bin", [0, 159, 146, 150])
            .build(),
    );
    unsupported.cursor_to(0).expect("cursor on raw.bin");
    execute(
        &mut unsupported,
        &registry,
        "view.quick_toggle",
        Value::Null,
    )
    .expect("enable binary quick view");
    let error = execute(
        &mut unsupported,
        &registry,
        "view.quick_search_open",
        Value::Null,
    )
    .expect_err("non-text quick view is refused");
    assert_eq!(error.kind, ApiErrorKind::UnsupportedViewerSearchMode);
}
