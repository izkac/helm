//! favorite-places task 1.2: the view behavior favorite places builds on, and the
//! contracts that do not exist yet.
//!
//! Characterization tests pin today's behavior and run in the default suite:
//! workspace construction, `navigate_file_tab` and `tab.new` start from the
//! configured `[panel]` defaults (F82; with no settings store that is the
//! listing engine's Name/Asc, hidden off), and restore reapplies the saved
//! sort and hidden visibility but never the filter.
//!
//! The contract tests started red (`#[ignore]`d) and each names the task that
//! turned it green; all now run in the default suite. They use only the public
//! Rust API: store files, JSON commands and `Workspace` methods. Command ids,
//! argument names and the TOML layout they send are the names task 1.3 froze
//! (`design/workspace-refresh/evidence/favorite-places/contract-freeze.md`).
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use quickthorn_api::{
    Command, FolderOpenArgs, FolderOpenMode, FolderResolveArgs, FolderWorkStatus, PaneSide,
    QueryResult,
};
use quickthorn_core::{
    build_registry, favorite_local_target, handle_command, FavoriteStore, ListingSession,
    PanelSettings, SessionStore, Settings, SettingsStore, SortDirection, SortKey, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{LocalProvider, MountTable, ProviderKind, VPath, VfsProvider};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(10);

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}

fn wait_complete(session: &ListingSession) {
    let deadline = Instant::now() + WAIT;
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
}

fn wait_pane(ws: &Workspace, side: PaneSide) {
    wait_complete(ws.column(side).active().file().expect("file tab").session());
}

fn row_names(ws: &Workspace, side: PaneSide) -> Vec<String> {
    ws.column(side)
        .active()
        .file()
        .expect("file tab")
        .query_window(0, 200)
        .rows
        .into_iter()
        .map(|row| row.name)
        .collect()
}

/// A fixture file: name, size, hidden.
type Spec = (&'static str, u64, bool);

fn fake_with(dirs: &[(&str, &[Spec])]) -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder();
    for (dir, files) in dirs {
        builder = builder.dir(dir);
        for (name, size, hidden) in *files {
            let full = format!("{dir}/{name}");
            builder = if *hidden {
                builder.hidden_file(&full, *size)
            } else {
                builder.file(&full, *size)
            };
        }
    }
    Arc::new(builder.build().with_kind(ProviderKind::Local))
}

fn mounts_of(vfs: &Arc<FakeVfs>) -> MountTable {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    mounts
}

fn open_args(ws: &Workspace, intent: &str, mode: FolderOpenMode, target: &str) -> FolderOpenArgs {
    FolderOpenArgs {
        expected: None,
        generation: 0,
        alias_expectation: None,
        destination: FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: None,
            target: Some(favorite_local_target(&path(target))),
            path: None,
            source: Default::default(),
            context: None,
            side: None,
        },
        context: ws.capture_folder_context(Some(PaneSide::Left)),
        mode,
        existing_tab: None,
        intent: intent.into(),
    }
}

fn open_folder(ws: &mut Workspace, intent: &str, mode: FolderOpenMode, target: &str) {
    let args = open_args(ws, intent, mode, target);
    ws.begin_folder_open(args).expect("begin folder open");
    let deadline = Instant::now() + WAIT;
    loop {
        let result = ws.folder_open_result(intent).expect("receipt");
        if result.status != FolderWorkStatus::Pending {
            assert_eq!(result.status, FolderWorkStatus::Opened, "{result:?}");
            return;
        }
        assert!(Instant::now() < deadline, "folder open never completed");
        std::thread::yield_now();
    }
}

fn execute(
    ws: &mut Workspace,
    id: &str,
    args: Value,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    let command: Command =
        serde_json::from_value(json!({"Execute": {"id": id, "args": args}})).expect("wire");
    handle_command(ws, &build_registry().expect("registry"), command)
}

fn target_json(value: &str) -> Value {
    serde_json::to_value(favorite_local_target(&path(value))).expect("target json")
}

/// Poll accepted folder work until `done` holds, so the assertions that follow see
/// the installed tabs and their completed listings.
fn settle(ws: &mut Workspace, what: &str, done: impl Fn(&Workspace) -> bool) {
    let deadline = Instant::now() + WAIT;
    loop {
        ws.poll_folder_work();
        if done(ws) {
            return;
        }
        assert!(Instant::now() < deadline, "never settled: {what}");
        std::thread::yield_now();
    }
}

fn tab_paths(ws: &Workspace, side: PaneSide) -> Vec<VPath> {
    ws.column(side)
        .tabs()
        .iter()
        .map(|tab| tab.file().expect("file tab").path().clone())
        .collect()
}

// ---------------------------------------------------------------------------
// Characterization: these pass today and must keep passing.
// ---------------------------------------------------------------------------

/// Normal navigation, including Back, keeps the tab's chosen sort and starts
/// the new listing with the default filter and hidden-entry visibility.
#[test]
fn navigation_preserves_chosen_sort_and_resets_filter_and_hidden() {
    let source: &[Spec] = &[
        ("a-small.txt", 1, false),
        ("b-large.txt", 300, false),
        ("c-mid.txt", 50, false),
        (".secret-a", 7, true),
    ];
    let destination: &[Spec] = &[
        ("x-small.txt", 1, false),
        ("y-large.txt", 900, false),
        ("z-mid.txt", 40, false),
        (".secret-b", 5, true),
    ];
    let vfs = fake_with(&[("/a", source), ("/b", destination)]);
    let mut ws = Workspace::new(mounts_of(&vfs), path("/a"), path("/b")).expect("workspace");
    wait_pane(&ws, PaneSide::Left);
    wait_pane(&ws, PaneSide::Right);

    ws.set_sort(SortKey::Size, SortDirection::Desc)
        .expect("sort");
    ws.toggle_hidden().expect("show hidden");
    ws.quick_filter("large").expect("filter");
    let session = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session();
    assert_eq!(session.sort(), (SortKey::Size, SortDirection::Desc));
    assert!(session.show_hidden());
    assert_eq!(session.filter().as_deref(), Some("large"));
    assert_eq!(row_names(&ws, PaneSide::Left), ["..", "b-large.txt"]);

    // "large" also matches the destination's y-large.txt, so a carried filter would
    // hide the other two files.
    ws.navigate(PaneSide::Left, path("/b")).expect("navigate");
    wait_pane(&ws, PaneSide::Left);
    let session = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session();
    assert_eq!(session.sort(), (SortKey::Size, SortDirection::Desc));
    assert!(!session.show_hidden());
    assert_eq!(session.filter(), None);
    assert_eq!(
        row_names(&ws, PaneSide::Left),
        ["..", "y-large.txt", "z-mid.txt", "x-small.txt"]
    );

    // Back keeps the tab's chosen sort and opens a fresh listing.
    ws.history_back().expect("back");
    wait_pane(&ws, PaneSide::Left);
    let session = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session();
    assert_eq!(session.sort(), (SortKey::Size, SortDirection::Desc));
    assert!(!session.show_hidden());
    assert_eq!(session.filter(), None);
    assert_eq!(
        row_names(&ws, PaneSide::Left),
        ["..", "b-large.txt", "c-mid.txt", "a-small.txt"]
    );
}

/// F82: configured `[panel]` defaults apply on workspace construction, on path
/// navigation (`navigate_file_tab`), on `tab.new`, and on a folder open whether
/// it creates a tab or reuses the current one. A restored tab keeps its saved
/// view; this test does not cover restore
/// (`restore_reapplies_saved_sort_and_hidden_but_not_the_filter` does).
#[test]
fn configured_panel_defaults_apply_on_construction_navigation_and_tab_new() {
    let files: &[Spec] = &[
        ("a-small.txt", 1, false),
        ("b-large.txt", 300, false),
        (".secret", 7, true),
    ];
    let vfs = fake_with(&[("/a", files), ("/b", files), ("/c", files), ("/d", files)]);
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    store
        .save(&Settings {
            panel: PanelSettings {
                show_hidden: true,
                sort_key: quickthorn_api::SortKey::Size,
                sort_direction: quickthorn_api::SortDirection::Desc,
            },
            ..Default::default()
        })
        .expect("seed settings");
    let mut ws = Workspace::new_with_settings(mounts_of(&vfs), path("/a"), path("/b"), Some(store))
        .expect("workspace");
    let view = |ws: &Workspace| {
        let session = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .session();
        wait_complete(session);
        (session.sort(), session.show_hidden())
    };
    let configured = ((SortKey::Size, SortDirection::Desc), true);

    assert_eq!(view(&ws), configured, "construction applies the defaults");

    ws.navigate(PaneSide::Left, path("/c")).expect("navigate");
    assert_eq!(
        view(&ws),
        configured,
        "navigating an existing tab applies them"
    );

    ws.new_tab(PaneSide::Left).expect("new tab");
    assert_eq!(view(&ws), configured, "tab.new applies them");

    open_folder(&mut ws, "current", FolderOpenMode::Current, "/d");
    assert_eq!(
        view(&ws),
        configured,
        "a current-tab folder open starts from the configured defaults"
    );

    open_folder(&mut ws, "new-tab", FolderOpenMode::NewTab, "/b");
    assert_eq!(view(&ws), configured, "a new-tab folder open applies them");
}

/// The session file keeps sort and hidden visibility per tab. It has no filter
/// field, so a restored tab never filters. Presets must not change this (they are
/// never persisted), and restore must not reapply one.
#[test]
fn restore_reapplies_saved_sort_and_hidden_but_not_the_filter() {
    let files: &[Spec] = &[
        ("a-small.txt", 1, false),
        ("b-large.txt", 300, false),
        ("c-mid.txt", 50, false),
        (".secret", 7, true),
    ];
    let vfs = fake_with(&[("/a", files)]);
    let dir = tempfile::tempdir().expect("tempdir");
    let session_path = dir.path().join("session.toml");

    let mut ws = Workspace::new(mounts_of(&vfs), path("/a"), path("/a")).expect("workspace");
    ws.set_session_store(SessionStore::at(&session_path));
    wait_pane(&ws, PaneSide::Left);
    ws.set_sort(SortKey::Size, SortDirection::Desc)
        .expect("sort");
    ws.toggle_hidden().expect("show hidden");
    ws.quick_filter("large").expect("filter");
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .session()
            .filter()
            .as_deref(),
        Some("large"),
        "the live tab must be filtered, or the restore assertion proves nothing"
    );
    ws.flush_session().expect("flush");
    drop(ws);

    let restored =
        Workspace::open_from_session(mounts_of(&vfs), SessionStore::at(&session_path), path("/a"))
            .expect("restore");
    wait_pane(&restored, PaneSide::Left);
    wait_pane(&restored, PaneSide::Right);
    let left = restored
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session();
    assert_eq!(left.sort(), (SortKey::Size, SortDirection::Desc));
    assert!(left.show_hidden());
    assert_eq!(left.filter(), None, "the filter is not restored");
    let all = ["a-small.txt", "b-large.txt", "c-mid.txt", ".secret"];
    let mut expected: Vec<(&str, u64)> = all
        .iter()
        .map(|name| {
            let size = files.iter().find(|(n, _, _)| n == name).expect("fixture").1;
            (*name, size)
        })
        .collect();
    expected.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    let mut names: Vec<String> = expected.iter().map(|(n, _)| (*n).to_owned()).collect();
    names.insert(0, "..".to_owned());
    assert_eq!(
        row_names(&restored, PaneSide::Left),
        names,
        "every file listed, hidden one included, in the saved size-descending order"
    );
    // The other tab was saved at defaults and stays there.
    let right = restored
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("file")
        .session();
    assert_eq!(right.sort(), (SortKey::Name, SortDirection::Asc));
    assert!(!right.show_hidden());
}

// ---------------------------------------------------------------------------
// Contracts that started red; each names the task that turned it green.
// ---------------------------------------------------------------------------

/// A workspace over the fixture below with an empty favorites store attached.
struct Places {
    ws: Workspace,
    store: FavoriteStore,
    _dir: tempfile::TempDir,
}

fn places(vfs: &Arc<FakeVfs>, settings: Option<SettingsStore>) -> Places {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut ws =
        Workspace::new_with_settings(mounts_of(vfs), path("/left"), path("/right"), settings)
            .expect("workspace");
    ws.attach_hotlist_store(store.clone())
        .expect("attach store");
    wait_pane(&ws, PaneSide::Left);
    wait_pane(&ws, PaneSide::Right);
    Places {
        ws,
        store,
        _dir: dir,
    }
}

fn mark_first_entry(ws: &mut Workspace, side: PaneSide) {
    ws.set_active_side(side);
    ws.cursor_first().expect("cursor");
    ws.cursor_down().expect("first content row");
    ws.toggle_selection().expect("mark");
}

fn record_id(result: Option<QueryResult>) -> String {
    match result {
        Some(QueryResult::FavoriteMutation(result)) => result.record_id.expect("record id"),
        other => panic!("expected a mutation result, got {other:?}"),
    }
}

/// Task 3.1. A pair stores a fixed left and right target; activating it in the
/// default new-tabs mode adds one tab to each pane and leaves both panes' prior
/// tabs and marks untouched.
#[test]
fn pair_activation_opens_a_tab_in_each_pane_and_keeps_prior_tabs_and_marks() {
    let marked: &[Spec] = &[("keep-1.txt", 1, false), ("keep-2.txt", 2, false)];
    let target_files: &[Spec] = &[("here.txt", 3, false)];
    let vfs = fake_with(&[
        ("/left", marked),
        ("/right", marked),
        ("/pair-left", target_files),
        ("/pair-right", target_files),
    ]);
    let Places { mut ws, _dir, .. } = places(&vfs, None);
    mark_first_entry(&mut ws, PaneSide::Left);
    mark_first_entry(&mut ws, PaneSide::Right);
    let prior = |ws: &Workspace, side: PaneSide| {
        let tab = ws.column(side).active();
        (
            tab.id(),
            tab.file().expect("file").path().clone(),
            tab.file().expect("file").selection().len(),
        )
    };
    let before = (prior(&ws, PaneSide::Left), prior(&ws, PaneSide::Right));
    assert_eq!(before.0 .2, 1);
    assert_eq!(before.1 .2, 1);

    let read = ws.hotlist_window(0, 0, None).expect("window").revision;
    let added = execute(
        &mut ws,
        "hotlist.add",
        json!({"record": {
            "id": "", "name": "Both panes", "kind": "pair",
            "left": target_json("/pair-left"), "right": target_json("/pair-right"),
        }, "expected_revision": read}),
    )
    .expect("a pair record is accepted");
    let id = record_id(added);
    execute(
        &mut ws,
        "hotlist.go",
        json!({"id": id, "pair_mode": "new_tabs"}),
    )
    .expect("a pair opens");
    settle(&mut ws, "a new tab in each pane", |ws| {
        ws.column(PaneSide::Left).tabs().len() == 2 && ws.column(PaneSide::Right).tabs().len() == 2
    });

    assert_eq!(
        tab_paths(&ws, PaneSide::Left),
        vec![before.0 .1.clone(), path("/pair-left")]
    );
    assert_eq!(
        tab_paths(&ws, PaneSide::Right),
        vec![before.1 .1.clone(), path("/pair-right")]
    );
    for (side, old) in [(PaneSide::Left, &before.0), (PaneSide::Right, &before.1)] {
        let kept = &ws.column(side).tabs()[0];
        assert_eq!(kept.id(), old.0);
        assert_eq!(kept.file().expect("file").selection().len(), old.2);
    }
}

/// Task 3.2. Open group as tabs: one new tab per member in saved order, the first
/// member's tab active. The saved order is deliberately not alphabetical.
#[test]
fn group_tabs_open_every_member_in_saved_order_with_the_first_active() {
    let files: &[Spec] = &[("f.txt", 1, false)];
    let members = ["/zeta", "/alpha", "/mid"];
    let mut dirs: Vec<(&str, &[Spec])> = vec![("/left", files), ("/right", files)];
    dirs.extend(members.iter().map(|dir| (*dir, files)));
    let vfs = fake_with(&dirs);
    let Places {
        mut ws,
        store,
        _dir,
    } = places(&vfs, None);

    let (snapshot, _) = store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::SaveGroup {
                group: quickthorn_api::FavoriteGroup {
                    id: String::new(),
                    name: "Work".into(),
                },
            },
        )
        .expect("group");
    let group_id = snapshot.groups()[0].id.clone();
    for (n, dir) in members.iter().enumerate() {
        store
            .mutate(
                None,
                quickthorn_api::FavoriteMutation::Add {
                    record: quickthorn_api::FavoriteRecord {
                        group_id: Some(group_id.clone()),
                        ..quickthorn_api::FavoriteRecord::folder(
                            "",
                            format!("member {n}"),
                            favorite_local_target(&path(dir)),
                        )
                    },
                },
            )
            .expect("member");
    }
    execute(&mut ws, "hotlist.refresh", Value::Null).expect("refresh");

    execute(
        &mut ws,
        "hotlist.open_group",
        json!({"group_id": group_id, "accept_truncation": false}),
    )
    .expect("the group opens");
    settle(&mut ws, "a tab per member", |ws| {
        ws.column(PaneSide::Left).tabs().len() == 1 + members.len()
    });

    let opened: Vec<VPath> = tab_paths(&ws, PaneSide::Left).split_off(1);
    assert_eq!(
        opened,
        members.iter().map(|dir| path(dir)).collect::<Vec<_>>()
    );
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &path(members[0])
    );
}

/// Task 3.3. A preset arrives with the activation: its sort, filter and hidden
/// visibility replace the configured `[panel]` defaults of the created tab, and
/// the listing the user first sees already reflects them. The three candidate
/// orders (engine default, configured default, preset) differ in this fixture.
#[test]
fn preset_arrival_overrides_configured_defaults_in_the_first_window() {
    let logs: &[Spec] = &[
        ("a.log", 10, false),
        ("b.log", 300, false),
        ("c.log", 50, false),
        ("d.txt", 999, false),
        (".hid.log", 20, true),
        (".hid.txt", 5000, true),
    ];
    let other: &[Spec] = &[("f.txt", 1, false)];
    let vfs = fake_with(&[("/left", other), ("/right", other), ("/logs", logs)]);
    let dir = tempfile::tempdir().expect("tempdir");
    let settings = SettingsStore::at(dir.path().join("settings.toml"));
    settings
        .save(&Settings {
            panel: PanelSettings {
                sort_key: quickthorn_api::SortKey::Name,
                sort_direction: quickthorn_api::SortDirection::Desc,
                show_hidden: false,
            },
            ..Default::default()
        })
        .expect("settings");
    let Places {
        mut ws,
        store,
        _dir,
    } = places(&vfs, Some(settings));

    let (snapshot, result) = store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Add {
                record: quickthorn_api::FavoriteRecord::folder(
                    "",
                    "Logs",
                    favorite_local_target(&path("/logs")),
                ),
            },
        )
        .expect("favorite");
    let id = result.record_id.expect("id");
    execute(&mut ws, "hotlist.refresh", Value::Null).expect("refresh");
    let mut target = target_json("/logs");
    target["view"] = json!({
        "sort": {"key": "size", "direction": "desc"},
        "filter": "log",
        "hidden": "show",
    });
    execute(
        &mut ws,
        "hotlist.edit",
        json!({
            "expected_revision": snapshot.revision(),
            "mutation": {"kind": "edit", "record": {"id": id, "name": "Logs", "target": target}},
        }),
    )
    .expect("a preset is accepted on the target");
    execute(&mut ws, "hotlist.go", json!({"id": id, "mode": "new_tab"})).expect("open");
    settle(&mut ws, "the arrival tab", |ws| {
        ws.column(PaneSide::Left).tabs().len() == 2
    });
    wait_pane(&ws, PaneSide::Left);

    // Expected from the fixture: names containing "log", hidden included, by size
    // descending. Name-descending (configured) would give d.txt first; the engine
    // default would start at a.log.
    let mut expected: Vec<&Spec> = logs
        .iter()
        .filter(|(name, _, _)| name.contains("log"))
        .collect();
    expected.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    let mut names: Vec<String> = expected
        .iter()
        .map(|(name, _, _)| (*name).to_owned())
        .collect();
    names.insert(0, "..".to_owned());
    let session = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session();
    assert_eq!(session.sort(), (SortKey::Size, SortDirection::Desc));
    assert_eq!(session.filter().as_deref(), Some("log"));
    assert!(session.show_hidden());
    assert_eq!(row_names(&ws, PaneSide::Left), names);
}

/// Task 3.4. `newest-file` puts the cursor on the visible file with the latest
/// modification time once the arrival listing completes. A folder newer than every
/// file must not win, and the winner is neither the first nor the alphabetically
/// last row. `FakeVfs` reports no mtime at all, so this uses a real directory with
/// explicit modification times.
#[test]
fn newest_file_landing_puts_the_cursor_on_the_latest_file_not_a_newer_folder() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    for name in ["left", "right", "dest"] {
        std::fs::create_dir(root.join(name)).expect("dir");
    }
    // Offsets from a fixed base; the winner is derived from this table.
    let base = SystemTime::now() - Duration::from_secs(100_000);
    let files: [(&str, u64); 3] = [("old.txt", 0), ("mid.log", 100), ("newest.dat", 300)];
    for (name, offset) in files {
        let file = root.join("dest").join(name);
        std::fs::write(&file, b"x").expect("file");
        std::fs::File::options()
            .write(true)
            .open(&file)
            .and_then(|file| file.set_modified(base + Duration::from_secs(offset)))
            .expect("mtime");
    }
    // Created after the files are stamped, so its mtime is "now", newer than all of them.
    std::fs::create_dir(root.join("dest").join("fresh-dir")).expect("folder");
    let newest = files
        .iter()
        .max_by_key(|(_, offset)| *offset)
        .expect("files")
        .0;

    let provider = Arc::new(LocalProvider::new(root.to_path_buf()));
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        provider.clone() as Arc<dyn VfsProvider + Send + Sync>,
    );
    let favorites = FavoriteStore::at(root.join("hotlist.toml"));
    let mut ws = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
    ws.attach_hotlist_store(favorites.clone()).expect("store");
    wait_pane(&ws, PaneSide::Left);

    let (snapshot, result) = favorites
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Add {
                record: quickthorn_api::FavoriteRecord::folder(
                    "",
                    "Dest",
                    favorite_local_target(&path("/dest")),
                ),
            },
        )
        .expect("favorite");
    let id = result.record_id.expect("id");
    execute(&mut ws, "hotlist.refresh", Value::Null).expect("refresh");
    let mut target = target_json("/dest");
    target["view"] = json!({"landing": "newest-file"});
    execute(
        &mut ws,
        "hotlist.edit",
        json!({
            "expected_revision": snapshot.revision(),
            "mutation": {"kind": "edit", "record": {"id": id, "name": "Dest", "target": target}},
        }),
    )
    .expect("a newest-file preset is accepted");
    execute(&mut ws, "hotlist.go", json!({"id": id, "mode": "new_tab"})).expect("open");
    settle(&mut ws, "the arrival tab", |ws| {
        ws.column(PaneSide::Left).tabs().len() == 2
    });
    wait_pane(&ws, PaneSide::Left);
    ws.apply_pending_session_rebinds();

    let tab = ws.column(PaneSide::Left).active().file().expect("file");
    let index = tab
        .cursor_view_index()
        .expect("the landing placed a cursor");
    let rows = tab.query_window(0, 50).rows;
    assert_eq!(rows[index as usize].name, newest);
    assert!(
        rows.iter().any(|row| row.name == "fresh-dir"),
        "the newer folder is listed but not chosen"
    );
}

/// Task 2.2. A document that declares v3 because it holds a pair loads; an ordinary
/// edit that leaves a place in the file keeps v3; removing the last place returns
/// the file to v2. Layout as frozen by task 1.3.
#[test]
fn v3_is_selected_while_a_pair_exists_and_v2_returns_when_it_is_removed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(
        store.path(),
        r#"version = 3
revision = 0

[[favorite]]
id = "favorite-a"
name = "A"
[favorite.target]
kind = "local"
segments = [{ kind = "text", value = "a" }]

[[favorite]]
id = "pair-ab"
name = "A and B"
kind = "pair"
[favorite.left]
kind = "local"
segments = [{ kind = "text", value = "a" }]
[favorite.right]
kind = "saved_connection"
connection_id = "conn-b"
relative_path = "reports"
"#,
    )
    .expect("seed");
    let declared = |store: &FavoriteStore| -> i64 {
        toml::from_str::<toml::Table>(&std::fs::read_to_string(store.path()).expect("file"))
            .expect("toml")["version"]
            .as_integer()
            .expect("version")
    };

    let loaded = store.load().expect("a v3 document with a pair loads");
    assert_eq!(declared(&store), 3, "loading never rewrites the file");

    let (after_add, _) = store
        .mutate(
            Some(&loaded.revision()),
            quickthorn_api::FavoriteMutation::Add {
                record: quickthorn_api::FavoriteRecord::folder(
                    "",
                    "B",
                    favorite_local_target(&path("/b")),
                ),
            },
        )
        .expect("ordinary edit");
    assert_eq!(declared(&store), 3, "a pair is still stored, so v3 stays");

    store
        .mutate(
            Some(&after_add.revision()),
            quickthorn_api::FavoriteMutation::Remove {
                id: "pair-ab".into(),
            },
        )
        .expect("remove the last place");
    assert_eq!(
        declared(&store),
        2,
        "no place left, so the file is v2 again"
    );
    assert_eq!(store.load().expect("reload").entries().len(), 2);
}
