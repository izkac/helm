//! favorite-dynamic-targets task 1.4: baseline controls and regressions.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, FolderOpenResult, FolderSearchArgs, FolderSearchSource, FolderWorkStatus, PaneSide,
    QueryResult,
};
use quickthorn_core::{
    build_registry, favorite_local_target, handle_command, FavoriteStore, LocalDateError, Workspace,
};
use quickthorn_testkit::{
    FakeEnvLookup, FakeKnownFolders, FakeLocalCalendar, FakeVfs, FaultRule, OpKind,
};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};

fn native(relative: &str) -> String {
    let root = if cfg!(windows) {
        "C:/quickthorn-dynamic-targets-fixture"
    } else {
        "/quickthorn-dynamic-targets-fixture"
    };
    format!("{root}/{relative}")
}

fn native_path(text: &str) -> VPath {
    VPath::from_os_path(Path::new(text)).expect("absolute native fixture path")
}

fn settle_listing(workspace: &Workspace, side: PaneSide) {
    let session = workspace
        .column(side)
        .active()
        .file()
        .expect("file")
        .session();
    let until = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "fixture listing did not complete");
}

fn fixture() -> (tempfile::TempDir, Workspace, Arc<FakeVfs>, FavoriteStore) {
    let source = native_path(&native("source"));
    let other = native_path(&native("other"));
    let destination = native_path(&native("destination/{release}"));
    let guid = native_path(&guid_literal());
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir(&source.display())
            .file_with_content(&format!("{source}/selected.txt"), b"keep selected")
            .dir(&other.display())
            .dir(&destination.display())
            .file_with_content(&format!("{destination}/resolved-child.txt"), b"resolved")
            // A folder at the unexpanded spelling must never be opened.
            .dir(&native_path(&native("destination/{{release}}")).display())
            .dir(&guid.display())
            .dir(&native_path(&native("builds")).display())
            .dir(&native_path(&native("builds/debug-only")).display())
            .file_with_content(
                &native_path(&native("builds/release-not-a-folder")).display(),
                b"not a candidate",
            )
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut workspace = Workspace::new(mounts, source, other).expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        settle_listing(&workspace, side);
    }
    workspace.cursor_last().expect("select source file");
    workspace.toggle_selection().expect("mark source file");
    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .selection()
            .len(),
        1
    );
    let dir = tempfile::tempdir().expect("isolated favorite store");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    workspace
        .attach_hotlist_store(store.clone())
        .expect("attach empty store");
    (dir, workspace, vfs, store)
}

fn execute(workspace: &mut Workspace, id: &str, args: Value) -> Option<QueryResult> {
    let command: Command = serde_json::from_value(json!({"Execute": {"id": id, "args": args}}))
        .expect("existing Execute wire envelope");
    handle_command(workspace, &build_registry().expect("registry"), command)
        .unwrap_or_else(|error| panic!("{id} must accept the dynamic-target contract: {error:?}"))
}

fn save(workspace: &mut Workspace, name: &str, target: Value) -> String {
    let revision = workspace
        .hotlist_window(0, 0, None)
        .expect("revision")
        .revision;
    match execute(
        workspace,
        "hotlist.add",
        json!({"record": {"id": "", "name": name, "target": target}, "expected_revision": revision}),
    ) {
        Some(QueryResult::FavoriteMutation(result)) => {
            assert!(result.changed, "the favorite must actually be saved");
            result.record_id.expect("saved favorite ID")
        }
        other => panic!("hotlist.add must return its saved record: {other:?}"),
    }
}

fn open(workspace: &mut Workspace, id: &str, mode: &str) -> FolderOpenResult {
    let context = workspace.capture_folder_context(Some(PaneSide::Left));
    let mut result = match execute(
        workspace,
        "hotlist.go",
        json!({"id": id, "context": context, "mode": mode}),
    ) {
        Some(QueryResult::FolderOpen(result)) => result,
        other => panic!("hotlist.go must return a folder-open outcome: {other:?}"),
    };
    let until = Instant::now() + Duration::from_secs(5);
    while result.status == FolderWorkStatus::Pending {
        assert!(
            Instant::now() < until,
            "favorite activation did not complete"
        );
        result = workspace
            .folder_open_result(&result.intent)
            .expect("open result");
        std::thread::yield_now();
    }
    result
}

fn guid_literal() -> String {
    let path = "ProgramData/Package Cache/{3F2504E0-4F89-11D3-9A0C-0305E82C3301}";
    if cfg!(windows) {
        format!("C:/{path}")
    } else {
        format!("/{path}")
    }
}

#[test]
fn guid_literal_favorite_is_stored_and_opened_without_interpreting_braces() {
    let (_dir, mut workspace, _vfs, store) = fixture();
    let path = native_path(&guid_literal());
    let target = favorite_local_target(&path);
    let id = save(&mut workspace, "Package cache", json!(target));
    assert_eq!(
        store
            .load()
            .expect("reload")
            .get_id(&id)
            .expect("favorite")
            .folder_target(),
        Some(&target)
    );

    assert_eq!(
        open(&mut workspace, &id, "current").status,
        FolderWorkStatus::Opened
    );
    settle_listing(&workspace, PaneSide::Left);
    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &path
    );
    assert_eq!(
        store
            .load()
            .expect("still literal")
            .get_id(&id)
            .expect("favorite")
            .folder_target(),
        Some(&target)
    );
}

#[test]
fn template_favorite_opens_the_resolved_folder_and_records_its_concrete_destination() {
    let (_dir, mut workspace, _vfs, store) = fixture();
    let template = native("destination/{{release}}");
    let target = json!({"kind": "template", "template": template});
    let id = save(&mut workspace, "Release", target.clone());
    let result = open(&mut workspace, &id, "other");
    assert_eq!(result.status, FolderWorkStatus::Opened);
    let resolved = native_path(&native("destination/{release}"));
    settle_listing(&workspace, PaneSide::Right);
    let file = workspace
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("resolved folder");
    assert_eq!(file.path(), &resolved);
    assert!(file
        .session()
        .query_window(0, 50)
        .rows
        .iter()
        .any(|row| row.name == "resolved-child.txt"));
    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("source")
            .path(),
        &native_path(&native("source"))
    );
    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("source")
            .selection()
            .len(),
        1
    );
    assert_eq!(workspace.active_side(), PaneSide::Left);

    let wire = serde_json::to_value(result).expect("open outcome");
    assert_eq!(wire["resolution"]["canonical_template"], template);
    assert_eq!(wire["resolution"]["outcome"]["kind"], "resolved");
    assert_eq!(
        wire["resolution"]["outcome"]["destination"]["target"],
        json!(favorite_local_target(&resolved))
    );
    let recent = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Recent,
            ..Default::default()
        })
        .expect("recents");
    assert_eq!(recent.total, 1);
    assert_eq!(recent.rows[0].target, favorite_local_target(&resolved));
    assert_eq!(
        serde_json::to_value(
            store
                .load()
                .expect("dynamic stays saved")
                .get_id(&id)
                .expect("favorite")
                .folder_target()
        )
        .expect("target"),
        target
    );
}

#[test]
fn picker_open_search_and_paging_keep_thousand_dynamic_records_cached_and_unresolved() {
    let (_dir, mut workspace, vfs, store) = fixture();
    let environment = Arc::new(FakeEnvLookup::default());
    let folders = Arc::new(FakeKnownFolders::default());
    let calendar = Arc::new(FakeLocalCalendar::new(Err(LocalDateError::Unavailable)));
    workspace.set_env_lookup(environment.clone());
    workspace.set_known_folders(folders.clone());
    workspace.set_local_calendar(calendar.clone());
    let templates: Vec<String> = (0..1000)
        .map(|n| match n {
            0 => native("source"),
            _ if n % 3 == 0 => {
                format!("{{env:QUICKTHORN_DYNAMIC_SEARCH_MUST_NOT_RESOLVE}}/project-{n}")
            }
            _ if n % 3 == 1 => format!("{{documents}}/project-{n}/{{yyyy}}"),
            _ => native(&format!("project-{n}/{{newest:release-*}}")),
        })
        .collect();
    let records: Vec<Value> = templates
        .iter()
        .enumerate()
        .map(|(n, template)| {
            json!({
                "id": format!("dynamic-{n}"), "name": format!("Project {n}"),
                "alias": format!("project{n}"), "group_id": "engineering",
                "target": {"kind": "template", "template": template},
            })
        })
        .collect();
    std::fs::write(
        store.path(),
        toml::to_string(&json!({
            "version": 4, "revision": 1, "favorite": records,
            "group": [{"id": "engineering", "name": "Engineering"}],
        }))
        .expect("v4 fixture document"),
    )
    .expect("seed dynamic store");
    workspace
        .attach_hotlist_store(store.clone())
        .expect("v4 dynamic favorites must load");
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let calls = vfs.fault_reports();
    let before = workspace.session_snapshot();
    // Any store read during a warm picker query must fail instead of silently passing.
    std::fs::write(store.path(), "broken TOML [").expect("queries use the cached collection");
    let first = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            ..Default::default()
        })
        .expect("open picker");
    assert!(
        environment.calls().is_empty(),
        "picker must not read environment"
    );
    assert!(
        folders.calls().is_empty(),
        "picker must not resolve known folders"
    );
    assert_eq!(
        calendar.calls(),
        0,
        "picker must not read the local calendar"
    );
    assert_eq!(first.total, templates.len() as u64);
    assert_eq!(first.rows.len(), 50);
    assert_eq!(first.rows[0].favorite_id.as_deref(), Some("dynamic-0"));
    assert!(
        first.rows[0].existing_tabs.is_empty(),
        "a template is not merged with its resolved open tab"
    );
    assert_eq!(
        workspace.dynamic_resolution_work_started(),
        0,
        "picker open and initial highlight must not start the actual resolver"
    );
    let wire = serde_json::to_value(&first.rows[0]).expect("dynamic observation");
    assert_eq!(wire["dynamic"]["template"], templates[0]);
    assert_eq!(wire["dynamic"]["class"], "no_io");
    assert_eq!(first.rows[0].path.as_str(), templates[0]);

    let last = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            offset: 950,
            expected_revision: Some(first.revision),
            ..Default::default()
        })
        .expect("page cached dynamic records");
    assert_eq!(
        last.rows
            .last()
            .expect("last result")
            .favorite_id
            .as_deref(),
        Some("dynamic-999")
    );
    for text in ["engineering project999", "project-999"] {
        let matches = workspace
            .folder_search(FolderSearchArgs {
                source: FolderSearchSource::Favorites,
                text: text.into(),
                ..Default::default()
            })
            .expect("search metadata and canonical template");
        assert_eq!(matches.total, 1, "{text}");
        assert_eq!(matches.rows[0].favorite_id.as_deref(), Some("dynamic-999"));
        assert_eq!(
            serde_json::to_value(&matches.rows[0]).expect("observation")["dynamic"]["template"],
            templates[999]
        );
    }
    assert_eq!(workspace.session_snapshot(), before);
    assert_eq!(
        vfs.fault_reports(),
        calls,
        "opening, searching and paging perform zero provider calls"
    );
    assert!(
        environment.calls().is_empty(),
        "search and paging must not read environment"
    );
    assert!(
        folders.calls().is_empty(),
        "search and paging must not resolve known folders"
    );
    assert_eq!(
        calendar.calls(),
        0,
        "search and paging must not read the local calendar"
    );
    // Resolver invocation counting awaits the actual task 4.1/4.4 resolver owner.
}

#[test]
fn failed_template_resolution_preserves_both_panes_tabs_marks_history_and_recents() {
    for mode in ["new_tab", "other_new_tab"] {
        let (_dir, mut workspace, vfs, store) = fixture();
        let template = native("builds/{newest:release-*}");
        let id = save(
            &mut workspace,
            "No matching build",
            json!({"kind": "template", "template": template}),
        );
        let panes = |workspace: &Workspace| {
            [PaneSide::Left, PaneSide::Right].map(|side| {
                workspace
                    .column(side)
                    .tabs()
                    .iter()
                    .map(|tab| {
                        let file = tab.file().expect("file");
                        (
                            tab.id(),
                            tab.route_generation(),
                            tab.route(),
                            file.cursor(),
                            file.selection().clone(),
                            tab.history().clone(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
        };
        let before_panes = panes(&workspace);
        let before = workspace.session_snapshot();
        let before_store = std::fs::read(store.path()).expect("saved store");
        let recent_args = || FolderSearchArgs {
            source: FolderSearchSource::Recent,
            ..Default::default()
        };
        let before_recent = workspace
            .folder_search(recent_args())
            .expect("before recents")
            .rows;
        vfs.schedule(
            FaultRule::delay(OpKind::List, Duration::ZERO).on_path(&native_path(&native("builds"))),
        );

        let result = open(&mut workspace, &id, mode);
        assert_eq!(result.status, FolderWorkStatus::Failed, "{mode}");
        let error = serde_json::to_value(result.error.expect("typed no-match failure"))
            .expect("error wire");
        assert_eq!(error["kind"]["DynamicTarget"]["error"]["kind"], "no_match");
        assert_eq!(
            error["kind"]["DynamicTarget"]["error"]["pattern"],
            "release-*"
        );
        assert_eq!(
            error["kind"]["DynamicTarget"]["error"]["parent"],
            json!(favorite_local_target(&native_path(&native("builds"))))
        );
        assert_eq!(
            panes(&workspace),
            before_panes,
            "tabs, routes, cursors, selections and history are unchanged"
        );
        assert_eq!(
            workspace.session_snapshot(),
            before,
            "focus and active tabs are unchanged"
        );
        assert_eq!(
            workspace
                .folder_search(recent_args())
                .expect("after recents")
                .rows,
            before_recent
        );
        assert_eq!(
            std::fs::read(store.path()).expect("store unchanged"),
            before_store
        );
        assert_eq!(
            vfs.fault_reports()[0].calls_seen,
            1,
            "the failed newest resolution lists its parent exactly once"
        );
    }
}
