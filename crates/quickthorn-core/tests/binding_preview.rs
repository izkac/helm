//! F2 binding previews and writes share the actual attached-store compositions.
#![allow(clippy::expect_used, clippy::panic)]
use quickthorn_api::{Command, PaneSide, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, FavoriteStore, UserKeymapStore,
    Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn fixture() -> (
    tempfile::TempDir,
    Workspace,
    UserKeymapStore,
    String,
    String,
    Arc<FakeVfs>,
) {
    let dir = tempfile::tempdir().expect("directory");
    let favorites = FavoriteStore::at(dir.path().join("favorites.toml"));
    std::fs::write(favorites.path(), "[[entry]]\nname = \"First\"\npath = \"/first\"\n[[entry]]\nname = \"Second\"\npath = \"/second\"\n").expect("favorites");
    let mut mounts = MountTable::new();
    let vfs = Arc::new(FakeVfs::builder().dir("/first").dir("/second").build());
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    // The session snapshot records the cursor's basename once rows land.
    let deadline = Instant::now() + Duration::from_secs(5);
    for side in [PaneSide::Left, PaneSide::Right] {
        let session = ws.column(side).active().file().expect("pane").session();
        while !session.is_complete() {
            assert!(
                Instant::now() < deadline,
                "{side:?} fixture listing did not finish"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    ws.attach_hotlist_store(favorites).expect("attach");
    let first = ws.hotlist().entries()[0].id.clone();
    let second = ws.hotlist().entries()[1].id.clone();
    let store = UserKeymapStore::at(dir.path().join("keymap.toml"));
    ws.set_user_keymap_store(store.clone());
    (dir, ws, store, first, second, vfs)
}
fn rebind(ws: &mut Workspace, chord: &str, id: &str) -> Value {
    let command: Command = serde_json::from_value(
        json!({"RebindKey":{"chord":chord,"command":"hotlist.go","args":{"id":id}}}),
    )
    .expect("wire");
    let result = handle_command(ws, &build_registry().expect("registry"), command).expect("rebind");
    assert!(matches!(result, Some(QueryResult::KeymapRebound { .. })));
    serde_json::to_value(result).expect("result")
}
#[test]
fn actual_rebind_reports_same_command_different_favorite_arguments_and_target() {
    let (_dir, mut ws, _store, first, second, _vfs) = fixture();
    rebind(&mut ws, "Alt+Shift+H", &first);
    let result = rebind(&mut ws, "Alt+Shift+H", &second);
    assert_eq!(result["KeymapRebound"]["displaced"], json!([]));
    assert_eq!(
        result["KeymapRebound"]["displaced_bindings"],
        json!([{
            "command":"hotlist.go", "binding":{"chord":"Alt+Shift+H", "args":{"id":first},
            "target":{"kind":"favorite","id":first,"name":"First"}}
        }])
    );
}

fn preview(ws: &mut Workspace, chord: &str, args: Value, host: Value) -> Value {
    let query: Query = serde_json::from_value(json!({"BindingPreview":{
        "chord":chord,"command":"hotlist.go","args":args,"host":host
    }}))
    .expect("preview wire");
    let result = handle_query(
        Some(ws),
        &build_registry().expect("registry"),
        &default_keymap().expect("default"),
        query,
    )
    .expect("preview");
    serde_json::to_value(result).expect("result")["BindingPreview"].clone()
}

#[test]
fn preview_uses_both_real_compositions_and_never_writes_or_rereads_favorites() {
    let (dir, mut ws, store, first, _, _vfs) = fixture();
    std::fs::write(store.path(), "# preserve these exact bytes\n").expect("overrides");
    let bytes = std::fs::read(store.path()).expect("bytes");
    // Metadata comes exclusively from the attached cache.
    std::fs::remove_file(dir.path().join("favorites.toml")).expect("remove source");
    let before = ws.session_snapshot();
    let filter = preview(&mut ws, "ctrl+f", json!({"id":first}), Value::Null);
    assert_eq!(filter["chord"], "Ctrl+F");
    assert_eq!(
        filter["target"],
        json!({"kind":"favorite","id":first,"name":"First"})
    );
    assert_eq!(filter["compositions"].as_array().expect("maps").len(), 2);
    for (index, composition) in ["desktop", "terminal"].iter().enumerate() {
        let map = &filter["compositions"][index];
        assert_eq!(map["composition"], *composition);
        assert_eq!(
            map["displaced_bindings"][0]["command"],
            "ui.quick_filter_open"
        );
    }
    let f2 = preview(&mut ws, "F2", json!({"id":first}), Value::Null);
    // UX-13: the base map's F2 is the rename alias.
    assert_eq!(
        f2["compositions"][0]["displaced_bindings"][0]["command"],
        "file.rename"
    );
    assert_eq!(
        f2["compositions"][1]["displaced_bindings"][0]["command"],
        "queue.panel_open"
    );
    assert_eq!(std::fs::read(store.path()).expect("bytes"), bytes);
    assert_eq!(ws.session_snapshot(), before);
}

#[test]
fn trusted_shipped_arguments_and_identical_user_captures_have_distinct_provenance() {
    let (_dir, mut ws, store, first, _, _vfs) = fixture();
    let shipped = preview(&mut ws, "Alt+F1", json!({"id":first}), Value::Null);
    let prior = &shipped["compositions"][0]["displaced_bindings"][0];
    assert_eq!(prior["command"], "panel.drive_menu");
    assert_eq!(prior["binding"]["args"], json!({"pane":"left"}));
    assert_eq!(
        prior["binding"]["target"],
        Value::Null,
        "shipped fixed args remain ordinary bindings"
    );
    std::fs::write(store.path(), "[[binding]]\nchord = \"Alt+F1\"\ncommand = \"panel.drive_menu\"\nargs = { pane = \"left\" }\n").expect("user capture");
    let user = preview(&mut ws, "Alt+F1", json!({"id":first}), Value::Null);
    for map in user["compositions"].as_array().expect("maps") {
        assert_eq!(
            map["displaced_bindings"][0]["binding"]["target"]["kind"],
            "unsupported"
        );
    }
    let receipt = rebind(&mut ws, "Alt+F1", &first);
    assert_eq!(
        receipt["KeymapRebound"]["displaced_bindings"],
        user["compositions"][0]["displaced_bindings"]
    );
}

#[test]
fn scoped_quick_keys_follow_each_composition_including_hidden_and_duplicate_targets() {
    let (dir, mut ws, _store, first, second, _vfs) = fixture();
    let mut document = serde_json::to_value(ws.hotlist()).expect("snapshot");
    let rows = document["favorite"].as_array_mut().expect("records");
    let mut duplicate = rows.pop().expect("second");
    duplicate["target"] = rows[0]["target"].clone();
    duplicate["quick_key"] = json!(2);
    for index in 0..13 {
        rows.push(json!({"id":format!("extra-{index}"),"name":format!("Extra {index}"),
            "target":quickthorn_core::favorite_local_target(&VPath::parse(&format!("/extra-{index}")).expect("path"))}));
    }
    let hidden = rows.last_mut().expect("hidden");
    hidden["quick_key"] = json!(9);
    let hidden_id = hidden["id"].as_str().expect("id").to_owned();
    let hidden_name = hidden["name"].as_str().expect("name").to_owned();
    rows.push(duplicate);
    let favorite_store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let snapshot: quickthorn_core::FavoriteSnapshot =
        serde_json::from_value(document).expect("snapshot");
    std::fs::write(
        favorite_store.path(),
        toml::to_string(&snapshot).expect("toml"),
    )
    .expect("seed");
    ws.hotlist_refresh().expect("real refresh");
    for (chord, desktop, terminal, owner, name, slot) in [
        ("Alt+2", true, false, second.as_str(), "Second", 2),
        ("Ctrl+2", false, true, second.as_str(), "Second", 2),
        (
            "Alt+9",
            true,
            false,
            hidden_id.as_str(),
            hidden_name.as_str(),
            9,
        ),
        (
            "Ctrl+9",
            false,
            true,
            hidden_id.as_str(),
            hidden_name.as_str(),
            9,
        ),
    ] {
        let result = preview(&mut ws, chord, json!({"id":first}), Value::Null);
        for (index, expected) in [desktop, terminal].iter().enumerate() {
            let overlap = &result["compositions"][index]["quick_key_overlap"];
            if *expected {
                assert_eq!(
                    *overlap,
                    json!({"slot":slot,"chord":chord,"id":owner,"name":name})
                );
            } else {
                assert!(overlap.is_null());
            }
        }
        let same = preview(&mut ws, chord, json!({"id":owner}), Value::Null);
        assert!(same["compositions"]
            .as_array()
            .expect("maps")
            .iter()
            .all(|map| map["quick_key_overlap"].is_null()));
    }
}

#[test]
fn host_warnings_are_exact_advisories_and_do_not_reserve_bindings() {
    let (_dir, mut ws, _store, first, _, _vfs) = fixture();
    for (host, chord, documentation) in [
        ("windows", "Meta+L", "https://support.microsoft.com/en-us/accessibility/windows/keyboard-shortcuts-in-windows"),
        ("windows", "Meta+D", "https://support.microsoft.com/en-us/accessibility/windows/keyboard-shortcuts-in-windows"),
        ("windows", "Alt+Tab", "https://support.microsoft.com/en-us/accessibility/windows/keyboard-shortcuts-in-windows"),
        ("windows", "Ctrl+Alt+Delete", "https://support.microsoft.com/en-us/accessibility/windows/keyboard-shortcuts-in-windows"),
        ("macos", "Meta+Space", "https://support.apple.com/en-ie/102650"),
        ("macos", "Meta+Tab", "https://support.apple.com/en-ie/102650"),
    ] {
        let result = preview(&mut ws, &chord.to_lowercase(), json!({"id":first}), json!(host));
        let warnings = result["host_warnings"].as_array().expect("warnings");
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0]["host"], host);
        assert_eq!(warnings[0]["chord"], chord);
        assert_eq!(warnings[0]["documentation"], documentation);
        assert!(!warnings[0]["reason"].as_str().expect("reason").is_empty());
        for none in [Value::Null, json!("linux")] {
            assert_eq!(preview(&mut ws, chord, json!({"id":first}), none)["host_warnings"], json!([]));
        }
        assert_eq!(preview(&mut ws, &format!("{chord}, H"), json!({"id":first}), json!(host))["host_warnings"], json!([]));
        rebind(&mut ws, chord, &first);
    }
    assert_eq!(
        preview(&mut ws, "Meta+Q", json!({"id":first}), json!("macos"))["host_warnings"],
        json!([])
    );
}

#[test]
fn displacement_keeps_exact_and_newly_shadowed_rows_but_reports_proper_prefix_separately() {
    let (_dir, mut ws, store, first, second, _vfs) = fixture();
    std::fs::write(
        store.path(),
        format!(
            r#"
[[binding]]
chord = "Ctrl+K"
command = "nav.parent"
[[binding]]
chord = "Ctrl+K, H"
command = "hotlist.go"
args = {{ id = "{second}" }}
[[binding]]
chord = "Ctrl+K, H, J"
command = "nav.enter"
[[binding]]
chord = "Ctrl+Shift+K, H"
command = "hotlist.go"
args = {{ id = "{first}" }}
[[binding]]
chord = "Ctrl+Shift+K, J"
command = "nav.enter"
[[binding]]
chord = "Ctrl+Shift+K, J, Z"
command = "nav.parent"
"#
        ),
    )
    .expect("keymap");
    let result = preview(&mut ws, "Ctrl+Shift+K", json!({"id":second}), Value::Null);
    let details = &result["compositions"][0]["displaced_bindings"];
    assert_eq!(
        details
            .as_array()
            .expect("details")
            .iter()
            .map(|d| d["binding"]["chord"].as_str().expect("chord"))
            .collect::<Vec<_>>(),
        ["Ctrl+Shift+K, H", "Ctrl+Shift+K, J"]
    );
    assert_eq!(details[0]["binding"]["args"], json!({"id":first}));
    assert!(result["compositions"][0]["shadowing_prefix"].is_null());
    let blocked = preview(&mut ws, "Ctrl+K, H", json!({"id":first}), Value::Null);
    for map in blocked["compositions"].as_array().expect("maps") {
        assert_eq!(map["shadowing_prefix"]["binding"]["chord"], "Ctrl+K");
        assert_eq!(map["shadowing_prefix"]["command"], "nav.parent");
        assert_eq!(
            map["displaced_bindings"].as_array().expect("details").len(),
            1
        );
        assert_eq!(
            map["displaced_bindings"][0]["binding"]["args"],
            json!({"id":second})
        );
    }
    let bytes = std::fs::read(store.path()).expect("bytes");
    let command = serde_json::from_value(
        json!({"RebindKey":{"chord":"Ctrl+K, H","command":"hotlist.go","args":{"id":first}}}),
    )
    .expect("wire");
    let error = handle_command(&mut ws, &build_registry().expect("registry"), command)
        .expect_err("prefix refusal");
    assert_eq!(error.kind, quickthorn_api::ApiErrorKind::InvalidChord);
    assert_eq!(std::fs::read(store.path()).expect("bytes"), bytes);
    let receipt = rebind(&mut ws, "Ctrl+Shift+K", &second);
    assert_eq!(receipt["KeymapRebound"]["displaced_bindings"], *details);
    assert_eq!(receipt["KeymapRebound"]["displaced"], json!(["nav.enter"]));
    let noop = preview(&mut ws, "Ctrl+Shift+K", json!({"id":second}), Value::Null);
    assert!(noop["compositions"]
        .as_array()
        .expect("maps")
        .iter()
        .all(|map| map["displaced_bindings"] == json!([])));
}

#[test]
fn safe_favorite_preview_uses_the_same_initial_stroke_guard_as_real_rebind() {
    let (_dir, mut ws, store, first, _, _vfs) = fixture();
    std::fs::write(store.path(), "# unchanged\n").expect("seed");
    let before = std::fs::read(store.path()).expect("bytes");
    let registry = build_registry().expect("registry");
    for chord in ["H", "Shift+H", "Enter", "Tab", "Up"] {
        let query = serde_json::from_value(
            json!({"BindingPreview":{"chord":chord,"command":"hotlist.go","args":{"id":first}}}),
        )
        .expect("wire");
        let error = handle_query(
            Some(&mut ws),
            &registry,
            &default_keymap().expect("map"),
            query,
        )
        .expect_err("unsafe initial key");
        assert_eq!(error.kind, quickthorn_api::ApiErrorKind::InvalidChord);
    }
    assert_eq!(std::fs::read(store.path()).expect("bytes"), before);
}

#[test]
fn preview_query_is_cache_only_with_live_provider_counters_and_no_product_side_effects() {
    use quickthorn_testkit::{FaultRule, OpKind};
    use quickthorn_vfs::VfsProvider;
    let (_dir, mut ws, store, first, _, vfs) = fixture();
    std::fs::write(store.path(), "# read only\n").expect("seed");
    let bytes = std::fs::read(store.path()).expect("bytes");
    for operation in [OpKind::List, OpKind::Metadata] {
        vfs.schedule(FaultRule::delay(operation, Duration::ZERO));
    }
    let calls = vfs.fault_reports();
    let before = ws.session_snapshot();
    let attempts = ws.connection_attempts().retained_count();
    for chord in ["Ctrl+F", "F2", "Alt+2", "Meta+L"] {
        preview(&mut ws, chord, json!({"id":first}), json!("windows"));
    }
    assert_eq!(vfs.fault_reports(), calls);
    assert_eq!(ws.connection_attempts().retained_count(), attempts);
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(std::fs::read(store.path()).expect("bytes"), bytes);
    assert!(ws.engine().is_none());
    // Prove the instrumentation is armed, rather than trusting a silent counter.
    vfs.metadata(&VPath::root()).expect("counter probe");
    assert_ne!(vfs.fault_reports(), calls);
}

#[test]
fn target_states_and_ordinary_argument_validation_are_truthful_without_writes() {
    let (dir, mut ws, store, first, _, _vfs) = fixture();
    std::fs::write(store.path(), "# never rewritten\n").expect("seed");
    let bytes = std::fs::read(store.path()).expect("bytes");
    assert_eq!(
        preview(&mut ws, "Alt+H", json!({"id":"missing"}), Value::Null)["target"],
        json!({"kind":"missing","id":"missing"})
    );
    for args in [
        json!({}),
        json!({"name":"First"}),
        json!({"id":first,"mode":"current"}),
    ] {
        let result = preview(&mut ws, "H", args.clone(), Value::Null);
        assert_eq!(result["args"], args);
        assert_eq!(result["target"]["kind"], "unsupported");
    }
    assert!(preview(&mut ws, "H", Value::Null, Value::Null)["target"].is_null());
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("map");
    for args in [
        json!({"id":3}),
        json!({"name":false}),
        json!({"mode":"bad"}),
        json!({"path":"/first"}),
        json!([]),
    ] {
        let query = serde_json::from_value(
            json!({"BindingPreview":{"chord":"Alt+H","command":"hotlist.go","args":args}}),
        )
        .expect("wire");
        assert_eq!(
            handle_query(Some(&mut ws), &registry, &keymap, query)
                .expect_err("malformed")
                .kind,
            quickthorn_api::ApiErrorKind::InvalidArguments
        );
    }
    for command in ["does.not.exist", "folders.copy_here"] {
        let query =
            serde_json::from_value(json!({"BindingPreview":{"chord":"Alt+H","command":command}}))
                .expect("wire");
        assert_eq!(
            handle_query(Some(&mut ws), &registry, &keymap, query)
                .expect_err("global registry only")
                .kind,
            quickthorn_api::ApiErrorKind::UnknownCommand
        );
    }
    // Existing grammar cannot represent these host-research candidate keys.
    for chord in ["Ctrl+Esc", "Alt+Meta+Esc"] {
        let query = serde_json::from_value(
            json!({"BindingPreview":{"chord":chord,"command":"hotlist.go","args":{"id":first}}}),
        )
        .expect("wire");
        assert_eq!(
            handle_query(Some(&mut ws), &registry, &keymap, query)
                .expect_err("grammar")
                .kind,
            quickthorn_api::ApiErrorKind::InvalidChord
        );
    }
    let mut document = serde_json::to_value(ws.hotlist()).expect("snapshot");
    document["favorite"][0]["target"] = json!({"kind":"unresolved_legacy","path":"old://folder","reason":"Choose a saved connection"});
    let snapshot: quickthorn_core::FavoriteSnapshot =
        serde_json::from_value(document).expect("snapshot");
    let favorites = dir.path().join("favorites.toml");
    std::fs::write(&favorites, toml::to_string(&snapshot).expect("toml")).expect("repair fixture");
    ws.hotlist_refresh().expect("refresh");
    assert_eq!(
        preview(&mut ws, "Alt+H", json!({"id":first}), Value::Null)["target"],
        json!({"kind":"needs_repair","id":first,"name":"First","reason":"Choose a saved connection"})
    );
    std::fs::write(&favorites, "this is not valid TOML").expect("corrupt CURRENT store");
    ws.hotlist_refresh().expect_err("current store diagnostic");
    for id in [first.as_str(), "missing"] {
        let result = preview(&mut ws, "Alt+H", json!({"id":id}), Value::Null);
        assert_eq!(result["target"]["kind"], "unavailable");
        assert_eq!(result["target"]["id"], id);
        assert!(!result["target"]["diagnostic"]
            .as_str()
            .expect("diagnostic")
            .is_empty());
    }
    assert_eq!(std::fs::read(store.path()).expect("bytes"), bytes);
}

#[test]
fn standalone_service_uses_one_loaded_snapshot_without_a_workspace_or_provider() {
    let dir = tempfile::tempdir().expect("directory");
    let favorites = FavoriteStore::at(dir.path().join("favorites.toml"));
    std::fs::write(
        favorites.path(),
        "[[entry]]\nname = \"Standalone\"\npath = \"/cached\"\n",
    )
    .expect("seed");
    let cache = favorites.load().expect("load once");
    let id = cache.entries()[0].id.clone();
    std::fs::remove_file(favorites.path()).expect("no reread");
    let result = quickthorn_core::binding_preview(
        quickthorn_core::KeymapSources::default(),
        &build_registry().expect("registry"),
        Ok(&cache),
        "Ctrl+F",
        "hotlist.go",
        json!({"id":id}),
        None,
    )
    .expect("preview without workspace");
    assert_eq!(
        result.target,
        Some(quickthorn_api::FavoriteBindingTarget::Favorite {
            id,
            name: "Standalone".into()
        })
    );
    assert!(!dir.path().join("keymap.toml").exists());
}

#[test]
fn actual_rebind_details_follow_the_workspaces_active_variant() {
    for variant in [
        quickthorn_core::KeymapVariant::Base,
        quickthorn_core::KeymapVariant::Terminal,
    ] {
        let (_dir, mut ws, _store, first, _, _vfs) = fixture();
        ws.set_keymap_variant(variant);
        let audit = preview(&mut ws, "F2", json!({"id":first}), Value::Null);
        let receipt = rebind(&mut ws, "F2", &first);
        let index = usize::from(variant == quickthorn_core::KeymapVariant::Terminal);
        assert_eq!(
            receipt["KeymapRebound"]["displaced_bindings"],
            audit["compositions"][index]["displaced_bindings"]
        );
        assert_eq!(
            receipt["KeymapRebound"]["displaced"],
            if index == 0 {
                json!(["file.rename"])
            } else {
                json!(["queue.panel_open"])
            }
        );
    }
}
