//! Current binding observations preserve every opaque effective-map row.
#![allow(clippy::expect_used, clippy::panic)]
use quickthorn_api::Query;
use quickthorn_core::{
    build_registry, default_keymap, handle_query, load_keymap, FavoriteStore, Keymap, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::Arc;

fn fixture() -> (tempfile::TempDir, Workspace, Keymap, String) {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let snapshot = store.upsert("Current label", VPath::root()).expect("seed");
    let id = snapshot.entries()[0].id.clone();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(FakeVfs::builder().build()));
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    ws.attach_hotlist_store(store).expect("attach");
    let custom = load_keymap(
        &format!(
            r#"
[[binding]]
chord = 'Alt+Shift+1'
command = 'hotlist.go'
args = {{ id = '{id}' }}
[[binding]]
chord = 'Alt+Shift+2'
command = 'hotlist.go'
args = {{ id = 'missing' }}
[[binding]]
chord = 'Alt+Shift+3'
command = 'hotlist.go'
args = {{}}
[[binding]]
chord = 'Alt+Shift+4'
command = 'hotlist.go'
args = {{ id = '{id}', mode = 'other' }}
[[binding]]
chord = 'Ctrl+K, H'
command = 'hotlist.go'
args = {{ id = '{id}' }}
[[binding]]
chord = 'Ctrl+K'
command = 'nav.parent'
"#
        ),
        &quickthorn_core::phase2a_commands(),
    )
    .expect("opaque custom rows");
    let map = Keymap::layered(&default_keymap().expect("default"), &custom);
    (dir, ws, map, id)
}
fn commands(ws: Option<&mut Workspace>, map: &Keymap) -> Value {
    let result = handle_query(
        ws,
        &build_registry().expect("registry"),
        map,
        Query::Commands { query: None },
    )
    .expect("commands");
    serde_json::to_value(result).expect("wire")["Commands"].clone()
}
fn command<'a>(commands: &'a Value, id: &str) -> &'a Value {
    commands
        .as_array()
        .expect("commands")
        .iter()
        .find(|row| row["id"] == id)
        .expect("command")
}
fn detail<'a>(command: &'a Value, chord: &str) -> &'a Value {
    command["binding_details"]
        .as_array()
        .expect("binding details")
        .iter()
        .find(|row| row["chord"] == chord)
        .expect("chord")
}
#[test]
fn commands_observe_current_cache_opaque_args_and_unchanged_legacy_chords() {
    let (dir, mut ws, map, id) = fixture();
    // The cache remains authoritative even when the actual file is now corrupt.
    std::fs::write(dir.path().join("favorites.toml"), "invalid = [").expect("corrupt source");
    let rows = commands(Some(&mut ws), &map);
    let go = command(&rows, "hotlist.go");
    let mut expected: Vec<_> = map
        .bindings()
        .filter(|(_, b)| b.command == "hotlist.go")
        .map(|(seq, _)| {
            seq.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .collect();
    expected.sort();
    assert_eq!(go["bindings"], json!(expected));
    assert_eq!(
        go["binding_details"]
            .as_array()
            .expect("details")
            .iter()
            .map(|d| &d["chord"])
            .collect::<Vec<_>>(),
        go["bindings"]
            .as_array()
            .expect("legacy")
            .iter()
            .collect::<Vec<_>>()
    );
    assert_eq!(detail(go, "Ctrl+D")["args"], Value::Null);
    assert_eq!(detail(go, "Ctrl+D")["target"], Value::Null);
    assert_eq!(
        detail(go, "Alt+Shift+1")["target"],
        json!({"kind":"favorite","id":id,"name":"Current label"})
    );
    assert_eq!(
        detail(go, "Ctrl+K, H")["target"]["id"],
        id,
        "prefix-hidden rows remain listed"
    );
    assert_eq!(
        detail(go, "Alt+Shift+2")["target"],
        json!({"kind":"missing","id":"missing"})
    );
    for chord in ["Alt+Shift+3", "Alt+Shift+4"] {
        let row = detail(go, chord);
        assert!(!row["args"].is_null());
        assert_eq!(row["target"]["kind"], "unsupported");
        assert!(!row["target"]["reason"].as_str().expect("reason").is_empty());
    }
    assert_eq!(
        detail(command(&rows, "panel.drive_menu"), "Alt+F1")["target"],
        Value::Null
    );
    ws.hotlist_refresh().expect_err("current load error");
    let unavailable = commands(Some(&mut ws), &map);
    for chord in ["Alt+Shift+1", "Alt+Shift+2"] {
        assert_eq!(
            detail(command(&unavailable, "hotlist.go"), chord)["target"]["kind"],
            "unavailable"
        );
    }
}
#[test]
fn legacy_commands_without_a_cache_report_unavailable_instead_of_missing() {
    let (_dir, _ws, map, _) = fixture();
    let rows = commands(None, &map);
    let go = command(&rows, "hotlist.go");
    for chord in ["Alt+Shift+1", "Alt+Shift+2"] {
        assert_eq!(detail(go, chord)["target"]["kind"], "unavailable");
    }
}

#[test]
fn observed_favorite_rows_use_only_their_current_id_and_exact_safe_arguments() {
    let (dir, mut ws, map, id) = fixture();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let mut document = serde_json::to_value(ws.hotlist()).expect("snapshot");
    let mut duplicate = document["favorite"][0].clone();
    duplicate["id"] = json!("duplicate-target");
    duplicate["name"] = json!("Same destination");
    document["favorite"]
        .as_array_mut()
        .expect("records")
        .push(duplicate);
    std::fs::write(store.path(), toml::to_string(&document).expect("toml"))
        .expect("seed duplicate");
    ws.hotlist_refresh().expect("refresh");
    let persisted = std::fs::read(store.path()).expect("store bytes");
    let registry = build_registry().expect("registry");
    // A second read would fail: every query must use the already-loaded cache.
    std::fs::remove_file(store.path()).expect("remove source");
    let observe = |ws: &mut Workspace, query| {
        serde_json::to_value(handle_query(Some(ws), &registry, &map, query).expect("observe"))
            .expect("wire")
    };
    let expected = json!(["Alt+Shift+1", "Ctrl+K, H"]);
    let hotlist = observe(
        &mut ws,
        Query::Hotlist {
            offset: 0,
            len: 50,
            expected_revision: None,
            filter: None,
        },
    );
    assert_eq!(hotlist["Hotlist"]["entries"][0]["id"], id);
    assert_eq!(hotlist["Hotlist"]["entries"][0]["bindings"], expected);
    assert_eq!(
        hotlist["Hotlist"]["entries"][1]["bindings"],
        json!([]),
        "same target must not borrow chords"
    );
    let favorite = observe(&mut ws, Query::Favorite { id: id.clone() });
    assert_eq!(favorite["Hotlist"]["entries"][0]["bindings"], expected);
    let search = observe(
        &mut ws,
        Query::FolderSearch {
            query: Default::default(),
        },
    );
    for row in search["FolderSearch"]["rows"].as_array().expect("rows") {
        assert_eq!(
            row["bindings"],
            if row["favorite_id"] == id {
                expected.clone()
            } else {
                json!([])
            }
        );
    }
    let context = ws.capture_folder_context(None);
    let menu = observe(&mut ws, Query::FolderQuickMenu { context });
    assert_eq!(
        menu["FolderQuickMenu"]["sections"][0]["rows"][0]["bindings"],
        expected
    );
    assert!(!String::from_utf8(persisted)
        .expect("utf8")
        .contains("bindings"));
    assert!(
        document["favorite"][0].get("bindings").is_none(),
        "persistent schema remains unchanged"
    );
}

#[test]
fn standalone_borrowed_cache_resolves_repair_remote_and_real_error_without_a_workspace() {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let records = json!({"version":2,"revision":1,"favorite":[
        {"id":"repair","name":"Repair label","target":{"kind":"unresolved_legacy","path":"old://path","reason":"Migration needs repair"}},
        {"id":"remote","name":"Disconnected remote","target":{"kind":"saved_connection","connection_id":"known-remote","relative_path":"folder"}}
    ]});
    std::fs::write(store.path(), toml::to_string(&records).expect("toml")).expect("seed");
    let loaded = store.load().expect("load once");
    std::fs::remove_file(store.path()).expect("remove file");
    let map = load_keymap("[[binding]]\nchord='Alt+1'\ncommand='hotlist.go'\nargs={id='repair'}\n[[binding]]\nchord='Alt+2'\ncommand='hotlist.go'\nargs={id='remote'}\n", &quickthorn_core::phase2a_commands()).expect("map");
    let registry = build_registry().expect("registry");
    let rows = serde_json::to_value(quickthorn_core::commands_snapshot(
        &registry,
        &map,
        Ok(&loaded),
        Some("hotlist.go"),
    ))
    .expect("wire");
    let expected: Vec<_> = registry
        .fuzzy_match("hotlist.go")
        .into_iter()
        .map(|meta| meta.id.to_string())
        .collect();
    assert_eq!(
        rows.as_array()
            .expect("rows")
            .iter()
            .map(|row| row["id"].as_str().expect("id"))
            .collect::<Vec<_>>(),
        expected
    );
    let go = command(&rows, "hotlist.go");
    assert_eq!(
        detail(go, "Alt+1")["target"],
        json!({"kind":"needs_repair","id":"repair","name":"Repair label","reason":"Migration needs repair"})
    );
    assert_eq!(
        detail(go, "Alt+2")["target"],
        json!({"kind":"favorite","id":"remote","name":"Disconnected remote"})
    );
    std::fs::write(store.path(), "broken = [").expect("bad document");
    let failure = store.load().expect_err("real load error");
    let unavailable = serde_json::to_value(quickthorn_core::commands_snapshot(
        &registry,
        &map,
        Err(&failure),
        None,
    ))
    .expect("wire");
    assert_eq!(
        detail(command(&unavailable, "hotlist.go"), "Alt+1")["target"]["diagnostic"],
        failure.to_string()
    );
}

fn composed(ws: &Workspace) -> Keymap {
    quickthorn_core::default_keymap_from_attached_stores_with_variant(
        quickthorn_core::KeymapSources {
            settings: ws.settings_store(),
            user: ws.user_keymap_store(),
        },
        quickthorn_core::KeymapVariant::Base,
    )
    .expect("compose")
    .keymap
}
fn mutate(
    ws: &mut Workspace,
    mutation: quickthorn_api::FavoriteMutation,
) -> quickthorn_api::FavoriteMutationResult {
    let write = ws
        .prepare_favorite_mutation(quickthorn_api::FavoriteMutationArgs {
            native_variables: Default::default(),
            expected_revision: ws.hotlist().revision(),
            mutation,
        })
        .expect("prepare mutation");
    ws.finish_favorite_write(write.perform())
        .expect("publish mutation")
}
#[test]
fn current_queries_track_rename_remove_undo_unbind_reset_and_identical_user_override() {
    use quickthorn_api::{Command, FavoriteMutation};
    let (dir, mut ws, _, id) = fixture();
    let store = quickthorn_core::UserKeymapStore::at(dir.path().join("keymap.toml"));
    std::fs::write(store.path(), format!("[[binding]]\nchord='Alt+Shift+1'\ncommand='hotlist.go'\nargs={{id='{id}'}}\n[[binding]]\nchord='Alt+F1'\ncommand='panel.drive_menu'\nargs={{pane='left'}}\n")).expect("override");
    ws.set_user_keymap_store(store.clone());
    let map = composed(&ws);
    let rows = commands(Some(&mut ws), &map);
    assert_eq!(
        detail(command(&rows, "panel.drive_menu"), "Alt+F1")["target"]["kind"],
        "unsupported",
        "matching shipped args still have user provenance"
    );
    let mut record = ws.hotlist().entries()[0].clone();
    record.name = "Renamed current label".into();
    mutate(&mut ws, FavoriteMutation::Edit { record });
    let rows = commands(Some(&mut ws), &map);
    assert_eq!(
        detail(command(&rows, "hotlist.go"), "Alt+Shift+1")["target"]["name"],
        "Renamed current label"
    );
    let keymap_bytes = std::fs::read(store.path()).expect("overrides");
    let removed = mutate(&mut ws, FavoriteMutation::Remove { id: id.clone() });
    let rows = commands(Some(&mut ws), &map);
    assert_eq!(
        detail(command(&rows, "hotlist.go"), "Alt+Shift+1")["target"],
        json!({"kind":"missing","id":id})
    );
    assert_eq!(
        std::fs::read(store.path()).expect("overrides"),
        keymap_bytes
    );
    mutate(
        &mut ws,
        FavoriteMutation::Undo {
            token: removed.undo_token.expect("undo token"),
        },
    );
    let rows = commands(Some(&mut ws), &map);
    assert_eq!(
        detail(command(&rows, "hotlist.go"), "Alt+Shift+1")["target"]["id"],
        id
    );
    let registry = build_registry().expect("registry");
    quickthorn_core::handle_command(
        &mut ws,
        &registry,
        Command::UnbindKey {
            chord: "Alt+Shift+1".into(),
        },
    )
    .expect("unbind");
    let map = composed(&ws);
    let rows = commands(Some(&mut ws), &map);
    assert!(!command(&rows, "hotlist.go")["bindings"]
        .as_array()
        .expect("chords")
        .contains(&json!("Alt+Shift+1")));
    quickthorn_core::handle_command(
        &mut ws,
        &registry,
        Command::ResetKeymap {
            chord: Some("Alt+F1".into()),
        },
    )
    .expect("reset");
    let map = composed(&ws);
    let rows = commands(Some(&mut ws), &map);
    assert_eq!(
        detail(command(&rows, "panel.drive_menu"), "Alt+F1")["target"],
        Value::Null
    );
}

#[test]
fn binding_observations_do_no_provider_work_or_connection_attempts() {
    use quickthorn_testkit::{FaultRule, OpKind};
    use quickthorn_vfs::VfsProvider;
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let loaded = store.upsert("Here", VPath::root()).expect("seed");
    let id = loaded.entries()[0].id.clone();
    let vfs = Arc::new(FakeVfs::builder().build());
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    ws.attach_hotlist_store(store.clone()).expect("attach");
    for side in [
        quickthorn_api::PaneSide::Left,
        quickthorn_api::PaneSide::Right,
    ] {
        let session = ws.column(side).active().file().expect("pane").session();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
    }
    let map = load_keymap(
        &format!("[[binding]]\nchord='Alt+H'\ncommand='hotlist.go'\nargs={{id='{id}'}}\n"),
        &quickthorn_core::phase2a_commands(),
    )
    .expect("map");
    for operation in [OpKind::List, OpKind::Metadata] {
        vfs.schedule(FaultRule::delay(operation, Duration::ZERO));
    }
    let calls = vfs.fault_reports();
    let attempts = ws.connection_attempts().retained_count();
    let before = ws.session_snapshot();
    let bytes = std::fs::read(store.path()).expect("bytes");
    let registry = build_registry().expect("registry");
    let context = ws.capture_folder_context(None);
    for query in [
        Query::Commands { query: None },
        Query::Hotlist {
            offset: 0,
            len: 50,
            expected_revision: None,
            filter: None,
        },
        Query::FolderSearch {
            query: Default::default(),
        },
        Query::FolderQuickMenu { context },
    ] {
        handle_query(Some(&mut ws), &registry, &map, query).expect("observe");
    }
    assert_eq!(vfs.fault_reports(), calls);
    assert_eq!(ws.connection_attempts().retained_count(), attempts);
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(std::fs::read(store.path()).expect("bytes"), bytes);
    assert!(ws.engine().is_none());
    vfs.metadata(&VPath::root()).expect("counter probe");
    assert_ne!(
        vfs.fault_reports(),
        calls,
        "prove the provider instrumentation fires"
    );
}
