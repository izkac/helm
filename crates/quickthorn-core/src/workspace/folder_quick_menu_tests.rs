use super::*;
use quickthorn_api::{FavoriteGroup, FavoriteRecord, FolderOpenContext};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::Arc;

fn target(path: &str) -> FavoriteTarget {
    favorite_local_target(&VPath::parse(path).expect("path"))
}

fn record(id: &str, path: &str, group: Option<&str>, slot: Option<u8>) -> FavoriteRecord {
    FavoriteRecord {
        group_id: group.map(str::to_owned),
        quick_key: slot,
        ..FavoriteRecord::folder(id, format!("Name {id}"), target(path))
    }
}

fn fixture() -> (Workspace, Arc<FakeVfs>) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/active")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let workspace = Workspace::new(
        mounts,
        VPath::parse("/active").expect("path"),
        VPath::root(),
    )
    .expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        let session = workspace
            .column(side)
            .active()
            .file()
            .expect("file")
            .session();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !session.is_complete() && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
    }
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, std::time::Duration::ZERO));
    }
    (workspace, vfs)
}

fn query(context: &FolderOpenContext) -> quickthorn_api::Query {
    serde_json::from_value(json!({"FolderQuickMenu":{"context":context}}))
        .expect("the core API must accept the quick-menu query")
}

fn menu(workspace: &mut Workspace, context: &FolderOpenContext, keymap: &crate::Keymap) -> Value {
    let result = crate::handle_query(
        Some(workspace),
        &crate::build_registry().expect("registry"),
        keymap,
        query(context),
    )
    .expect("quick menu");
    serde_json::to_value(result).expect("response")["FolderQuickMenu"].clone()
}

fn favorite_rows(menu: &Value) -> Vec<&Value> {
    menu["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .filter(|section| matches!(section["kind"].as_str(), Some("ungrouped" | "group")))
        .flat_map(|section| section["rows"].as_array().expect("rows"))
        .collect()
}

fn resolve_navigation(
    workspace: &mut Workspace,
    context: &FolderOpenContext,
    favorite: bool,
) -> std::result::Result<Option<quickthorn_api::QueryResult>, quickthorn_api::ApiError> {
    let args = if favorite {
        json!({"favorite_id":"kept", "source":"favorites", "context":context})
    } else {
        json!({"target":target("/recent"), "source":"recent", "context":context})
    };
    crate::handle_command(
        workspace,
        &crate::build_registry().expect("registry"),
        serde_json::from_value(json!({"Execute":{"id":"folders.resolve","args":args}}))
            .expect("resolve command"),
    )
}

fn resolve_transfer(
    workspace: &mut Workspace,
    context: &FolderOpenContext,
    favorite: bool,
) -> std::result::Result<quickthorn_api::QueryResult, quickthorn_api::ApiError> {
    let input = if favorite {
        json!({"kind":"favorite", "id":"kept"})
    } else {
        json!({"kind":"target", "target":target("/recent"), "source":"recent"})
    };
    crate::handle_query(
        Some(workspace),
        &crate::build_registry().expect("registry"),
        &crate::Keymap::default(),
        serde_json::from_value(json!({"ResolveTransferDestination":{"query":{
            "input":input, "context":context, "generation":7
        }}}))
        .expect("transfer query"),
    )
}

#[test]
fn quick_menu_freshness_rejects_same_pane_context() {
    let (mut workspace, _) = fixture();
    let mut context = workspace.capture_folder_context(None);
    context.other = context.source.clone();
    assert_eq!(
        crate::handle_query(
            Some(&mut workspace),
            &crate::build_registry().expect("registry"),
            &crate::Keymap::default(),
            query(&context),
        )
        .expect_err("opposite capture must name the other pane")
        .kind,
        quickthorn_api::ApiErrorKind::FolderTargetStale
    );
}

#[test]
fn quick_menu_closed_source_or_opposite_tab_refuses_query_and_both_pick_paths() {
    for closed in [PaneSide::Left, PaneSide::Right] {
        let (mut workspace, _) = fixture();
        workspace
            .hotlist
            .favorite
            .push(record("kept", "/kept", None, Some(1)));
        let context = workspace.capture_folder_context(Some(PaneSide::Left));
        workspace.new_tab(closed).expect("replacement tab");
        workspace.close_tab(closed, 0).expect("close captured tab");
        assert_eq!(
            crate::handle_query(
                Some(&mut workspace),
                &crate::build_registry().expect("registry"),
                &crate::Keymap::default(),
                query(&context)
            )
            .expect_err("closed tab query")
            .kind,
            quickthorn_api::ApiErrorKind::FolderTargetStale
        );
        assert_eq!(
            resolve_navigation(&mut workspace, &context, true)
                .expect_err("closed tab navigation pick")
                .kind,
            quickthorn_api::ApiErrorKind::FolderTargetStale
        );
        assert_eq!(
            resolve_transfer(&mut workspace, &context, true)
                .expect_err("closed tab transfer pick")
                .kind,
            quickthorn_api::ApiErrorKind::FolderTargetStale
        );
    }
}

#[test]
fn quick_menu_freshness_navigation_pick_checks_both_captures_for_ids_and_targets() {
    let (mut workspace, _) = fixture();
    workspace
        .hotlist
        .favorite
        .push(record("kept", "/kept", None, Some(1)));
    let original = workspace.capture_folder_context(None);
    for favorite in [true, false] {
        for broken in 0..3 {
            let mut context = original.clone();
            match broken {
                0 => context.source.route_generation += 1,
                1 => context.other.route_generation += 1,
                _ => context.other = context.source.clone(),
            }
            assert_eq!(
                resolve_navigation(&mut workspace, &context, favorite)
                    .expect_err("pick-only navigation must reject invalid original capture")
                    .kind,
                quickthorn_api::ApiErrorKind::FolderTargetStale,
                "favorite={favorite}, broken={broken}"
            );
        }
    }
}

#[test]
fn quick_menu_freshness_transfer_pick_checks_both_captures_for_ids_and_targets() {
    let (mut workspace, _) = fixture();
    workspace
        .hotlist
        .favorite
        .push(record("kept", "/kept", None, Some(1)));
    let original = workspace.capture_folder_context(None);
    for favorite in [true, false] {
        for broken in 0..3 {
            let mut context = original.clone();
            match broken {
                0 => context.source.route_generation += 1,
                1 => context.other.route_generation += 1,
                _ => context.other = context.source.clone(),
            }
            assert_eq!(
                resolve_transfer(&mut workspace, &context, favorite)
                    .expect_err("pick-only transfer must reject invalid original capture")
                    .kind,
                quickthorn_api::ApiErrorKind::FolderTargetStale,
                "favorite={favorite}, broken={broken}"
            );
        }
    }
}

#[test]
fn quick_menu_freshness_unavailable_cache_refuses_retained_ids_on_both_pick_paths() {
    let (mut workspace, _) = fixture();
    workspace
        .hotlist
        .favorite
        .push(record("kept", "/kept", None, Some(1)));
    let context = workspace.capture_folder_context(None);
    let temp = tempfile::tempdir().expect("temporary store");
    let path = temp.path().join("favorites.toml");
    std::fs::write(
        &path,
        toml::to_string(&workspace.hotlist).expect("document"),
    )
    .expect("seed");
    workspace
        .attach_hotlist_store(crate::HotlistStore::at(&path))
        .expect("attach");
    std::fs::write(&path, "malformed = [").expect("corrupt");
    let refresh = workspace.prepare_favorites_refresh().expect("refresh");
    assert!(workspace.finish_favorite_write(refresh.perform()).is_err());
    let navigation = resolve_navigation(&mut workspace, &context, true);
    let transfer = resolve_transfer(&mut workspace, &context, true);
    for error in [
        navigation.expect_err("navigation refuses retained ID"),
        transfer.expect_err("transfer refuses retained ID"),
    ] {
        assert_eq!(error.kind, quickthorn_api::ApiErrorKind::HotlistSyntax);
        assert!(error.reason.contains("favorites.toml"));
    }
    // Typed Recent targets have no dependency on the unavailable favorite cache.
    assert!(resolve_navigation(&mut workspace, &context, false).is_ok());
    assert!(resolve_transfer(&mut workspace, &context, false).is_ok());
}

#[test]
fn quick_menu_freshness_activation_checks_opposite_capture_even_for_current_mode() {
    let (mut workspace, _) = fixture();
    workspace
        .hotlist
        .favorite
        .push(record("kept", "/kept", None, Some(1)));
    let mut context = workspace.capture_folder_context(None);
    context.other.route_generation += 1;
    let command = serde_json::from_value(json!({"Execute":{
        "id":"hotlist.go", "args":{"id":"kept", "context":context}
    }}))
    .expect("favorite command");
    assert_eq!(
        crate::handle_command(
            &mut workspace,
            &crate::build_registry().expect("registry"),
            command
        )
        .expect_err("current-mode activation retains both original captures")
        .kind,
        quickthorn_api::ApiErrorKind::FolderTargetStale
    );
}

#[test]
fn quick_menu_slots_keep_hidden_and_noncanonical_ids_across_reorder_and_browse_filters() {
    let (mut workspace, _) = fixture();
    workspace.hotlist.group.push(FavoriteGroup {
        id: "work".into(),
        name: "Work".into(),
    });
    workspace.hotlist.favorite = vec![
        record("grouped", "/active", Some("work"), Some(1)),
        record("ungrouped", "/active", None, Some(2)),
    ];
    for n in 0..11 {
        workspace.hotlist.favorite.push(record(
            &format!("extra{n}"),
            &format!("/extra{n}"),
            None,
            None,
        ));
    }
    workspace
        .hotlist
        .favorite
        .push(record("hidden", "/", None, Some(3)));
    let context = workspace.capture_folder_context(Some(PaneSide::Left));
    let original = menu(&mut workspace, &context, &crate::Keymap::default());
    let ids: Vec<_> = favorite_rows(&original)
        .iter()
        .map(|row| row["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids[0], "ungrouped");
    assert!(!ids.contains(&"grouped") && !ids.contains(&"hidden"));
    let browse = workspace
        .cached_folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            ..Default::default()
        })
        .expect("Browse");
    assert_eq!(
        browse
            .rows
            .iter()
            .find(|row| row.target == target("/active"))
            .expect("canonical")
            .id,
        "grouped"
    );
    let raw = workspace.hotlist_window(0, 50, None).expect("F1");
    assert!(raw.entries.iter().any(|row| row.id == "grouped"));
    assert!(raw.entries.iter().any(|row| row.id == "ungrouped"));
    let assigned: Vec<_> = workspace
        .hotlist
        .entries()
        .iter()
        .filter_map(|row| row.quick_key.map(|slot| (slot, row.id.clone())))
        .collect();
    let keys = |view: &Value| {
        view["quick_keys"]
            .as_array()
            .expect("slots")
            .iter()
            .map(|row| {
                (
                    row["slot"].as_u64().expect("slot") as u8,
                    row["id"].as_str().expect("id").to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(keys(&original), assigned);
    // Reorder every unslotted row while leaving the globally canonical duplicate first.
    workspace.hotlist.favorite[2..].reverse();
    workspace.hotlist.revision += 1;
    let filtered = workspace
        .cached_folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            text: "extra".into(),
            len: 1,
            ..Default::default()
        })
        .expect("filtered Browse");
    assert_eq!(filtered.rows.len(), 1);
    assert!(filtered.rows.iter().all(|row| row.quick_key.is_none()));
    assert_eq!(
        filtered
            .quick_keys
            .iter()
            .map(|key| (key.slot, key.id.clone()))
            .collect::<Vec<_>>(),
        assigned
    );
    let reordered = menu(&mut workspace, &context, &crate::Keymap::default());
    assert_ne!(original["store_revision"], reordered["store_revision"]);
    assert_eq!(keys(&reordered), assigned);
    for (_, id) in &assigned {
        let result = workspace
            .resolve_transfer_destination(quickthorn_api::FolderDestinationArgs {
                input: quickthorn_api::FolderDestinationInput::Favorite {
                    id: id.clone(),
                    side: None,
                },
                context: Some(context.clone()),
                generation: 1,
            })
            .expect("direct ID pick, never Browse result token");
        assert_eq!(result.favorite_id.as_deref(), Some(id.as_str()));
        assert_eq!(
            result.destination.target,
            *workspace
                .hotlist
                .get_id(id)
                .expect("record")
                .folder_target()
                .expect("folder")
        );
    }
    // Store edits do not change the original captured tab or route generation.
    workspace
        .hotlist
        .favorite
        .iter_mut()
        .find(|row| row.id == "ungrouped")
        .expect("record")
        .place = quickthorn_api::FavoritePlace::Folder(target("/").into());
    workspace.hotlist.revision += 1;
    let resolved = workspace
        .resolve_folder_destination(quickthorn_api::FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: Some("ungrouped".into()),
            target: None,
            path: None,
            context: Some(context.clone()),
            source: FolderSearchSource::Favorites,
            side: None,
        })
        .expect("current ID after edit");
    assert_eq!(resolved.target, target("/"));
    workspace
        .hotlist
        .favorite
        .retain(|row| row.id != "ungrouped");
    let error: quickthorn_api::ApiError = workspace
        .resolve_folder_destination(quickthorn_api::FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: Some("ungrouped".into()),
            target: None,
            path: None,
            context: Some(context.clone()),
            source: FolderSearchSource::Favorites,
            side: None,
        })
        .expect_err("removed ID")
        .into();
    assert_eq!(error.kind, quickthorn_api::ApiErrorKind::FavoriteNotFound);
    // The hidden slot opens its real target through the production command gateway.
    let command = serde_json::from_value(
        json!({"Execute":{"id":"hotlist.go","args":{"id":"hidden","context":context}}}),
    )
    .expect("command");
    let result = crate::handle_command(
        &mut workspace,
        &crate::build_registry().expect("registry"),
        command,
    )
    .expect("activation")
    .expect("receipt");
    let quickthorn_api::QueryResult::FolderOpen(result) = result else {
        panic!("folder receipt")
    };
    workspace
        .wait_folder_open(&result.intent, std::time::Duration::from_secs(5))
        .expect("opened hidden slot");
    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &VPath::root()
    );
}

#[test]
fn quick_menu_thousand_cached_favorites_and_picks_do_no_io_or_lifecycle_work() {
    let (mut workspace, vfs) = fixture();
    let connection_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted_calls = Arc::clone(&connection_calls);
    workspace.set_sftp_connector(Arc::new(
        super::super::connection_attempts::StubSftpConnector::new(move |_| {
            counted_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(quickthorn_vfs::VfsError::Unsupported {
                op: "unexpected cached-query connection",
            })
        }),
    ));
    let engine = Arc::new(quickthorn_ops::Engine::new(
        vfs.clone(),
        workspace.job_event_sink(),
    ));
    workspace.attach_engine(Arc::clone(&engine));
    let jobs_before = engine.jobs().len();
    let temp = tempfile::tempdir().expect("stores");
    let connections = crate::ConnectionStore::at(temp.path().join("connections.toml"));
    let saved = connections
        .create(crate::SavedConnection {
            id: String::new(),
            nickname: "Disconnected".into(),
            kind: crate::ConnectionKind::Sftp,
            host: "offline.example".into(),
            port: 22,
            username: "user".into(),
            remote_root: Some("/".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("saved connection");
    workspace.set_connection_store(connections.clone());
    workspace.hotlist.favorite = (0..1000)
        .map(|n| {
            let mut row = record(
                &format!("f{n}"),
                &format!("/local{n}"),
                None,
                (n < 9).then_some((n + 1) as u8),
            );
            if n % 2 == 0 {
                row.place = quickthorn_api::FavoritePlace::Folder(
                    FavoriteTarget::SavedConnection {
                        connection_id: saved.id.clone(),
                        relative_path: format!("remote{n}"),
                    }
                    .into(),
                );
            }
            row
        })
        .collect();
    workspace.hotlist.favorite[999].quick_key = workspace.hotlist.favorite[8].quick_key.take();
    let records = workspace.hotlist.entries().to_vec();
    let store = crate::HotlistStore::at(temp.path().join("favorites.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&workspace.hotlist).expect("document"),
    )
    .expect("seed");
    workspace
        .attach_hotlist_store(store.clone())
        .expect("hydrate favorites");
    std::fs::write(store.path(), "broken = [").expect("no favorite reread");
    std::fs::write(connections.path(), "broken = [").expect("no connection reread");
    workspace.folder_state.visits().recent =
        (0..20).map(|n| target(&format!("/recent{n}"))).collect();
    workspace.note_folder_navigation(PaneSide::Left, 0);
    let visits_before = {
        let visits = workspace.folder_state.visits();
        (visits.recent.clone(), visits.pending.len(), visits.revision)
    };
    let context = workspace.capture_folder_context(Some(PaneSide::Left));
    let before = workspace.session_snapshot();
    let attempts = (
        workspace.connection_attempts().pending_count(),
        workspace.connection_attempts().retained_count(),
        workspace.connection_attempts().generation(),
    );
    let view = menu(&mut workspace, &context, &crate::Keymap::default());
    let unique = records
        .iter()
        .map(|row| row.folder_target().expect("folder"))
        .collect::<std::collections::HashSet<_>>()
        .len();
    assert_eq!(view["favorites_total"], unique);
    assert_eq!(favorite_rows(&view).len(), unique.min(12));
    assert_eq!(view["favorites_omitted"], unique.saturating_sub(12));
    assert_eq!(
        view["quick_keys"].as_array().expect("slots").len(),
        records.iter().filter(|row| row.quick_key.is_some()).count()
    );
    assert!(favorite_rows(&view)
        .iter()
        .any(|row| row["availability"]["kind"] == "connection_required"));
    for section in view["sections"].as_array().expect("sections") {
        let rows = section["rows"].as_array().expect("rows");
        match section["kind"].as_str().expect("kind") {
            "recent" => assert_eq!(rows.len(), visits_before.0.len().min(5)),
            "suggested" => panic!("no suggestion source exists"),
            _ => {}
        }
    }
    // Query and both picks keep current cached remote identity without connecting.
    for row in &records {
        let navigation = workspace
            .resolve_folder_destination(quickthorn_api::FolderResolveArgs {
                project: None,
                dynamic_resolution: None,
                favorite_id: Some(row.id.clone()),
                target: None,
                path: None,
                context: Some(context.clone()),
                source: FolderSearchSource::Favorites,
                side: None,
            })
            .expect("cached navigation pick");
        let row_target = row.folder_target().expect("folder");
        assert_eq!(&navigation.target, row_target);
        let transfer = workspace
            .resolve_transfer_destination(quickthorn_api::FolderDestinationArgs {
                input: quickthorn_api::FolderDestinationInput::Favorite {
                    id: row.id.clone(),
                    side: None,
                },
                context: Some(context.clone()),
                generation: 1,
            })
            .expect("cached transfer pick");
        assert_eq!(&transfer.destination.target, row_target);
    }
    workspace.folder_state.visits().recent.clear();
    let recent = resolve_navigation(&mut workspace, &context, false)
        .expect("typed frozen Recent target")
        .expect("destination");
    let quickthorn_api::QueryResult::FolderDestination(recent) = recent else {
        panic!("destination")
    };
    assert_eq!(recent.target, target("/recent"));
    // Restore only our deliberate Recent-list edit before checking observer purity.
    workspace.folder_state.visits().recent = visits_before.0.clone();
    assert_eq!(workspace.session_snapshot(), before);
    assert_eq!(workspace.hotlist.entries(), records);
    assert_eq!(
        (
            workspace.connection_attempts().pending_count(),
            workspace.connection_attempts().retained_count(),
            workspace.connection_attempts().generation(),
        ),
        attempts
    );
    assert_eq!(
        connection_calls.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert_eq!(engine.jobs().len(), jobs_before);
    let visits = workspace.folder_state.visits();
    assert_eq!(
        (visits.recent.clone(), visits.pending.len(), visits.revision),
        visits_before
    );
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
    assert_eq!(
        std::fs::read(store.path()).expect("unchanged store"),
        b"broken = ["
    );
    assert_eq!(
        std::fs::read(connections.path()).expect("unchanged connections"),
        b"broken = ["
    );
}

/// F71: the cap cuts the menu in its displayed order, so it can end inside a
/// later group and leave the last one out.
#[test]
fn quick_menu_cap_keeps_the_displayed_order_across_groups() {
    let (mut workspace, _vfs) = fixture();
    workspace.hotlist.group = ["b", "a"]
        .map(|id| FavoriteGroup {
            id: id.into(),
            name: format!("Group {id}"),
        })
        .into();
    workspace.hotlist.favorite = vec![
        record("a", "/a", Some("a"), None),
        record("b0", "/b0", Some("b"), None),
        record("b1", "/b1", Some("b"), None),
    ];
    for n in 0..11 {
        let (id, path) = (format!("plain{n}"), format!("/plain{n}"));
        workspace
            .hotlist
            .favorite
            .push(record(&id, &path, None, None));
    }
    let context = workspace.capture_folder_context(Some(PaneSide::Left));
    let keymap = crate::Keymap::from_bindings([].into(), Default::default());
    let capped = menu(&mut workspace, &context, &keymap);

    let mut expected: Vec<_> = (0..11).map(|n| format!("plain{n}")).collect();
    expected.push("b0".into());
    let shown: Vec<_> = favorite_rows(&capped)
        .iter()
        .map(|row| row["id"].as_str().expect("id").to_owned())
        .collect();
    assert_eq!(shown, expected);
    let names: Vec<_> = capped["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .filter(|section| section["kind"] == "group")
        .map(|section| section["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, ["Group b"]);
    assert_eq!(capped["favorites_omitted"], 2);
}

#[test]
fn quick_menu_group_order_counts_recents_and_live_bindings_are_cached() {
    let (mut workspace, vfs) = fixture();
    workspace.hotlist.group = vec![
        FavoriteGroup {
            id: "b".into(),
            name: "Second saved first".into(),
        },
        FavoriteGroup {
            id: "a".into(),
            name: "First saved second".into(),
        },
    ];
    workspace.hotlist.favorite = vec![
        record("grouped", "/same", Some("a"), Some(1)),
        record("ungrouped", "/same", None, Some(2)),
        record("a", "/a", Some("a"), None),
        record("b", "/b", Some("b"), None),
        record("plain", "/plain", None, None),
    ];
    let keymap = crate::Keymap::from_bindings(
        [
            (
                vec!["Ctrl+J".parse().expect("chord")],
                crate::keymap::Binding {
                    command: "hotlist.go".into(),
                    args: json!({"id":"ungrouped"}),
                },
            ),
            (
                vec!["Ctrl+K".parse().expect("chord")],
                crate::keymap::Binding {
                    command: "hotlist.go".into(),
                    args: json!({"id":"ungrouped","mode":"other"}),
                },
            ),
        ]
        .into(),
        Default::default(),
    );
    let context = workspace.capture_folder_context(Some(PaneSide::Left));
    let first = menu(&mut workspace, &context, &keymap);
    assert_eq!(
        favorite_rows(&first)
            .iter()
            .map(|row| row["id"].as_str().expect("id"))
            .collect::<Vec<_>>(),
        ["ungrouped", "plain", "b", "a"]
    );
    assert_eq!(
        first["sections"]
            .as_array()
            .expect("sections")
            .iter()
            .map(|section| section["kind"].as_str().expect("kind"))
            .collect::<Vec<_>>(),
        ["ungrouped", "group", "group"]
    );
    assert_eq!(first["sections"][1]["id"], "b");
    assert_eq!(first["sections"][2]["id"], "a");
    assert_eq!(
        first["sections"][0]["rows"][0]["bindings"],
        json!(["Ctrl+J"])
    );
    assert_eq!(first["sections"][0]["rows"][0]["quick_key"], 2);
    let raw = workspace.hotlist.entries().to_vec();
    let browse = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            ..Default::default()
        })
        .expect("Browse");
    assert_eq!(
        browse
            .rows
            .iter()
            .find(|row| row.target == target("/same"))
            .expect("duplicate")
            .id,
        "grouped"
    );
    assert_eq!(
        workspace
            .hotlist_window(0, 50, None)
            .expect("F1")
            .entries
            .iter()
            .map(|row| &row.id)
            .collect::<Vec<_>>(),
        raw.iter().map(|row| &row.id).collect::<Vec<_>>()
    );
    for n in 0..12 {
        workspace.hotlist.favorite.push(record(
            &format!("extra{n}"),
            &format!("/extra{n}"),
            None,
            (n == 11).then_some(3),
        ));
    }
    let unique: std::collections::HashSet<_> = workspace
        .hotlist
        .entries()
        .iter()
        .map(|row| row.folder_target().expect("folder"))
        .collect();
    let total = unique.len();
    let recent = [
        "/active", "/same", "/extra11", "/recent0", "/recent1", "/recent2", "/recent3", "/recent4",
        "/recent5",
    ];
    workspace.folder_state.visits().recent = recent.iter().map(|path| target(path)).collect();
    let capped = menu(&mut workspace, &context, &keymap);
    assert_eq!(capped["favorites_total"], total);
    assert_eq!(capped["favorites_shown"], 12);
    assert_eq!(capped["favorites_omitted"], total - 12);
    assert_eq!(favorite_rows(&capped).len(), 12);
    let recents = capped["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .find(|section| section["kind"] == "recent")
        .expect("Recent")["rows"]
        .as_array()
        .expect("rows");
    let expected: Vec<_> = recent
        .iter()
        .filter(|path| !["/active", "/same"].contains(path))
        .take(5)
        .map(|path| target(path))
        .collect();
    assert_eq!(
        recents
            .iter()
            .map(
                |row| serde_json::from_value::<FavoriteTarget>(row["target"].clone())
                    .expect("target")
            )
            .collect::<Vec<_>>(),
        expected
    );
    assert!(recents.iter().all(|row| row["favorite_id"].is_null()
        && row["quick_key"].is_null()
        && row["bindings"] == json!([])));
    let assigned: Vec<_> = workspace
        .hotlist
        .entries()
        .iter()
        .filter_map(|row| {
            row.quick_key
                .map(|slot| json!({"slot":slot,"id":row.id,"name":row.name}))
        })
        .collect();
    let mut assigned = assigned;
    assigned.sort_by_key(|row| row["slot"].as_u64());
    assert_eq!(capped["quick_keys"], json!(assigned));
    assert_eq!(capped["store_revision"], workspace.hotlist.revision());
    let order_before = workspace.hotlist.entries().to_vec();
    workspace.note_folder_navigation(PaneSide::Left, 0);
    workspace.record_successful_folder_visits();
    assert_eq!(workspace.hotlist.entries(), order_before);
    workspace.set_record_recent_folders(false);
    let disabled = menu(&mut workspace, &context, &keymap);
    assert!(disabled["sections"]
        .as_array()
        .expect("sections")
        .iter()
        .all(|section| section["kind"] != "recent" && section["kind"] != "suggested"));
    let fresh = menu(&mut workspace, &context, &crate::Keymap::default());
    assert_eq!(favorite_rows(&fresh)[0]["bindings"], json!([]));
    for report in vfs.fault_reports() {
        assert_eq!(
            report.calls_seen, 0,
            "observation must not perform provider work: {report:?}"
        );
    }
}

#[test]
fn quick_menu_refuses_absent_workspace_and_stale_captures() {
    let (mut workspace, _) = fixture();
    let mut context = workspace.capture_folder_context(None);
    let registry = crate::build_registry().expect("registry");
    let keymap = crate::Keymap::default();
    assert_eq!(
        crate::handle_query(None, &registry, &keymap, query(&context))
            .expect_err("workspace required")
            .kind,
        quickthorn_api::ApiErrorKind::NoWorkspace
    );
    context.source.route_generation += 1;
    assert_eq!(
        crate::handle_query(Some(&mut workspace), &registry, &keymap, query(&context))
            .expect_err("source capture stale")
            .kind,
        quickthorn_api::ApiErrorKind::FolderTargetStale
    );
    context = workspace.capture_folder_context(None);
    context.other.route_generation += 1;
    assert_eq!(
        crate::handle_query(Some(&mut workspace), &registry, &keymap, query(&context))
            .expect_err("other capture stale")
            .kind,
        quickthorn_api::ApiErrorKind::FolderTargetStale
    );
}

#[test]
fn quick_menu_store_failure_hides_retained_favorites_but_keeps_recents_without_rereads() {
    let (mut workspace, vfs) = fixture();
    let context = workspace.capture_folder_context(None);
    let keymap = crate::Keymap::default();
    let empty = menu(&mut workspace, &context, &keymap);
    assert_eq!(empty["store"]["kind"], "empty");
    assert_eq!(empty["sections"], json!([]));
    workspace
        .hotlist
        .favorite
        .push(record("kept", "/kept", None, Some(1)));
    let temp = tempfile::tempdir().expect("temporary store");
    let path = temp.path().join("favorites.toml");
    let valid = toml::to_string(&workspace.hotlist).expect("store document");
    std::fs::write(&path, &valid).expect("write store");
    workspace
        .attach_hotlist_store(crate::HotlistStore::at(&path))
        .expect("load store once");
    std::fs::remove_file(&path).expect("remove on-disk store");
    let cached = menu(&mut workspace, &context, &keymap);
    assert_eq!(cached["store"]["kind"], "loaded");
    assert_eq!(
        favorite_rows(&cached).len(),
        workspace.hotlist.entries().len()
    );
    std::fs::write(&path, "malformed = [").expect("corrupt store");
    let refresh = workspace
        .prepare_favorites_refresh()
        .expect("prepare refresh");
    assert!(workspace.finish_favorite_write(refresh.perform()).is_err());
    workspace.folder_state.visits().recent = [target("/kept"), target("/recent")].into();
    let unavailable = menu(&mut workspace, &context, &keymap);
    assert_eq!(unavailable["store"]["kind"], "unavailable");
    assert!(unavailable["store"]["diagnostic"]
        .as_str()
        .expect("diagnostic")
        .contains("favorites.toml"));
    assert!(favorite_rows(&unavailable).is_empty());
    assert_eq!(unavailable["quick_keys"], json!([]));
    for count in ["favorites_total", "favorites_shown", "favorites_omitted"] {
        assert_eq!(unavailable[count], 0);
    }
    assert_eq!(unavailable["sections"][0]["kind"], "recent");
    assert_eq!(
        unavailable["sections"][0]["rows"]
            .as_array()
            .expect("Recent")
            .len(),
        workspace.folder_state.visits().recent.len()
    );
    assert_eq!(
        workspace
            .hotlist_window(0, 50, None)
            .expect("retained F1 snapshot")
            .total,
        workspace.hotlist.entries().len() as u64
    );
    std::fs::write(&path, valid).expect("repair disk without refreshing cache");
    assert_eq!(menu(&mut workspace, &context, &keymap), unavailable);
    for report in vfs.fault_reports() {
        assert_eq!(report.calls_seen, 0, "cached observation: {report:?}");
    }
}

#[test]
fn quick_menu_observation_does_not_record_completed_pending_visits() {
    let (mut workspace, _) = fixture();
    workspace
        .folder_state
        .visits()
        .recent
        .push_back(target("/recorded"));
    workspace.note_folder_navigation(PaneSide::Left, 0);
    let before = {
        let visits = workspace.folder_state.visits();
        assert!(
            !visits.pending.is_empty(),
            "completed navigation still awaits the lifecycle recorder"
        );
        (visits.recent.clone(), visits.pending.len(), visits.revision)
    };
    let context = workspace.capture_folder_context(Some(PaneSide::Left));
    let observed = menu(&mut workspace, &context, &crate::Keymap::default());
    assert_eq!(observed["sections"][0]["kind"], "recent");
    assert_eq!(
        observed["sections"][0]["rows"][0]["target"],
        serde_json::to_value(target("/recorded")).expect("target")
    );
    let visits = workspace.folder_state.visits();
    assert_eq!(
        visits.recent, before.0,
        "observation must not record a completed pending visit"
    );
    assert_eq!(
        visits.pending.len(),
        before.1,
        "only the lifecycle recorder drains pending visits"
    );
    assert_eq!(visits.revision, before.2);
}

/// Everything a pick-only request must leave alone: session snapshot, each
/// tab's ID, route generation and history, recent folders, attempt generation.
type PickOnlyState = (
    crate::session_store::Session,
    Vec<(TabId, u64, crate::workspace::history::History)>,
    Vec<FavoriteTarget>,
    u64,
);

fn pick_only_state(workspace: &mut Workspace) -> PickOnlyState {
    let tabs = [PaneSide::Left, PaneSide::Right]
        .into_iter()
        .flat_map(|side| {
            workspace
                .column(side)
                .tabs()
                .iter()
                .map(|tab| (tab.id(), tab.route_generation(), tab.history().clone()))
                .collect::<Vec<_>>()
        })
        .collect();
    let recent = workspace
        .folder_state
        .visits()
        .recent
        .iter()
        .cloned()
        .collect();
    let attempts = workspace.connection_attempts().generation();
    (workspace.session_snapshot(), tabs, recent, attempts)
}

type GoResult = std::result::Result<Option<quickthorn_api::QueryResult>, quickthorn_api::ApiError>;

fn go(workspace: &mut Workspace, args: Value) -> GoResult {
    let command: quickthorn_api::Command =
        serde_json::from_value(json!({"Execute": {"id": "hotlist.go", "args": args}}))
            .expect("wire");
    crate::handle_command(
        workspace,
        &crate::build_registry().expect("registry"),
        command,
    )
}

/// favorite-places Decision 9: `hotlist.go { id, side }` is a pick-only request.
/// It answers that side's durable destination without its preset, and changes
/// no pane, tab, history, recent folder or connection. Pairs cannot be stored
/// before task 2.x, so the pair lives only in the in-memory cache here.
#[test]
fn hotlist_go_side_resolves_one_side_of_a_pair_without_changing_anything() {
    let (mut workspace, _vfs) = fixture();
    workspace.hotlist.favorite.push(FavoriteRecord {
        place: quickthorn_api::FavoritePlace::Pair {
            left: quickthorn_api::FavoritePlaceTarget {
                target: target("/active"),
                view: Some(quickthorn_api::FavoriteViewPreset {
                    filter: Some("log".into()),
                    ..Default::default()
                }),
            },
            right: target("/").into(),
        },
        ..FavoriteRecord::folder("pair", "Pair", target("/unused"))
    });
    workspace.hotlist.favorite.push(FavoriteRecord::folder(
        "folder",
        "Folder",
        target("/active"),
    ));
    let before = pick_only_state(&mut workspace);

    for (side, expected) in [("left", target("/active")), ("right", target("/"))] {
        let result = go(&mut workspace, json!({"id": "pair", "side": side})).expect("pick");
        let Some(quickthorn_api::QueryResult::FolderDestination(destination)) = result else {
            panic!("expected a pick-only destination, got {result:?}");
        };
        assert_eq!(
            destination.target, expected,
            "{side}: the side's target, no preset"
        );
        assert_eq!(destination.source, FolderSearchSource::Favorites);
    }

    let field = |result: GoResult| match result {
        Err(quickthorn_api::ApiError {
            kind: quickthorn_api::ApiErrorKind::FavoriteValidation { field },
            ..
        }) => field,
        other => panic!("expected a typed field error, got {other:?}"),
    };
    assert_eq!(
        field(go(&mut workspace, json!({"id": "folder", "side": "left"}))),
        "side"
    );
    for (name, extra) in [
        ("pair_mode", json!({"pair_mode": "new_tabs"})),
        ("swap", json!({"swap": true})),
        ("mode", json!({"mode": "new_tab"})),
    ] {
        let mut args = json!({"id": "pair", "side": "left"});
        args.as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("object").clone());
        assert_eq!(field(go(&mut workspace, args)), name);
    }
    assert_eq!(pick_only_state(&mut workspace), before, "nothing changed");
}
