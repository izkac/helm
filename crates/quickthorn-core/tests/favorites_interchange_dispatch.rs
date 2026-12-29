//! F9/4.1: shared dispatch must publish actual domain outcomes.
#![allow(clippy::expect_used, clippy::unwrap_used)]
use quickthorn_api::*;
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, ConnectionStore, FavoriteStore,
    Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

struct Fixture {
    ws: Workspace,
    root: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), Arc::new(FakeVfs::builder().build()));
        let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).unwrap();
        ws.attach_hotlist_store(FavoriteStore::at(root.path().join("hotlist.toml")))
            .unwrap();
        Self { ws, root }
    }
    fn exec(&mut self, id: &str, args: serde_json::Value) -> Result<Option<QueryResult>, ApiError> {
        handle_command(
            &mut self.ws,
            &build_registry().unwrap(),
            Command::Execute {
                binding_chord: None,
                id: id.into(),
                args,
            },
        )
    }
    fn query(&mut self, query: Query) -> Result<QueryResult, ApiError> {
        handle_query(
            Some(&mut self.ws),
            &build_registry().unwrap(),
            &default_keymap().unwrap(),
            query,
        )
    }
    // Unexpected result variants must fail this test-only extractor.
    #[allow(clippy::panic)]
    fn start(&mut self, source: FavoritesImportSource, text: &str) -> String {
        let path = self.root.path().join("source");
        fs::write(&path, text).unwrap();
        let result = self
            .exec(
                "hotlist.import.preview",
                serde_json::json!({"source":source,"path":path}),
            )
            .unwrap();
        let Some(QueryResult::FavoritesImportStarted(started)) = result else {
            panic!("typed preview identity")
        };
        assert_eq!(started.state, FavoritesImportState::Pending);
        started.preview
    }
    // Unexpected result variants must fail this test-only extractor.
    #[allow(clippy::panic)]
    fn ready(&mut self, preview: &str) -> FavoritesImportPreviewWindow {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let QueryResult::FavoritesImportPreview(window) = self
                .query(Query::FavoritesImportPreview {
                    preview: preview.into(),
                    offset: 0,
                    len: 200,
                    status: None,
                })
                .unwrap()
            else {
                panic!("preview")
            };
            if window.state != FavoritesImportState::Pending {
                return *window;
            }
            assert!(Instant::now() < deadline, "worker must settle");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
fn kind(error: FavoritesInterchangeError) -> ApiErrorKind {
    ApiErrorKind::FavoritesInterchange {
        error: Box::new(error),
    }
}

#[test]
fn f9_shared_apply_export_and_favorites_undo_publish_durable_domain_results() {
    let mut f = Fixture::new();
    let path = f.root.path().join("incoming");
    let preview = f.start(
        FavoritesImportSource::TotalCommander,
        &format!("[DirMenu]\nmenu1=Incoming\ncmd1=cd {}\n", path.display()),
    );
    let window = f.ready(&preview);
    assert_eq!(window.state, FavoritesImportState::Ready);
    let Some(QueryResult::FavoritesImportApplied(applied)) = f
        .exec(
            "hotlist.import.apply",
            serde_json::json!({"preview":preview,"expected_revision":window.store_revision}),
        )
        .unwrap()
    else {
        panic!("applied")
    };
    let snapshot = f.ws.hotlist_store().unwrap().load().unwrap();
    assert_eq!(
        snapshot
            .entries()
            .iter()
            .map(|r| r.id.clone())
            .collect::<Vec<_>>(),
        applied.favorite_ids
    );
    assert_eq!(snapshot.entries()[0].name, "Incoming");
    assert_eq!(snapshot.revision(), applied.revision);
    let destination = f.root.path().join("export.toml");
    let Some(QueryResult::FavoritesExported(exported)) = f
        .exec(
            "hotlist.export",
            serde_json::json!({"format":"quickthorn","path":destination}),
        )
        .unwrap()
    else {
        panic!("exported")
    };
    assert_eq!(exported.written, snapshot.entries().len() as u64);
    let document = fs::read_to_string(&destination).unwrap();
    assert!(document.contains("Incoming") && !document.contains(&applied.favorite_ids[0]));
    assert_eq!(
        f.exec(
            "hotlist.export",
            serde_json::json!({"format":"quickthorn","path":destination})
        )
        .unwrap_err()
        .kind,
        kind(FavoritesInterchangeError::DestinationExists)
    );
    f.exec("hotlist.undo",serde_json::json!({"expected_revision":applied.revision,"mutation":{"kind":"undo","token":applied.undo_token.unwrap()}})).unwrap();
    assert!(f
        .ws
        .hotlist_store()
        .unwrap()
        .load()
        .unwrap()
        .entries()
        .is_empty());
    let QueryResult::Hotlist(live) = f.query(Query::hotlist()).unwrap() else {
        panic!("live favorites")
    };
    assert!(live.entries.is_empty());
}

#[test]
fn f9_shared_queries_require_workspace_and_replacement_cancel_make_ids_stale() {
    let registry = build_registry().unwrap();
    let keymap = default_keymap().unwrap();
    for query in [
        Query::FavoritesImportPreview {
            preview: "import:old".into(),
            offset: 0,
            len: 50,
            status: None,
        },
        Query::FavoritesImportConnectionMatches {
            preview: "import:old".into(),
            candidate: "line1".into(),
            offset: 0,
            len: 50,
        },
    ] {
        assert_eq!(
            handle_query(None, &registry, &keymap, query)
                .unwrap_err()
                .kind,
            ApiErrorKind::NoWorkspace
        );
    }
    let mut f = Fixture::new();
    let first = f.start(FavoritesImportSource::Gtk, "file:///tmp/first First\n");
    let _ = f.ready(&first);
    let second = f.start(FavoritesImportSource::Gtk, "file:///tmp/second Second\n");
    for preview in [&first, &second] {
        if preview == &second {
            f.exec(
                "hotlist.import.cancel",
                serde_json::json!({"preview":preview}),
            )
            .unwrap();
        }
        let query = Query::FavoritesImportPreview {
            preview: preview.clone(),
            offset: 0,
            len: 50,
            status: None,
        };
        assert_eq!(
            f.query(query).unwrap_err().kind,
            kind(FavoritesInterchangeError::StalePreview {
                preview: preview.clone()
            })
        );
    }
}

#[test]
fn f9_shared_matching_ids_are_complete_bounded_cached_and_preview_bound() {
    let mut f = Fixture::new();
    let connections = ConnectionStore::at(f.root.path().join("connections.toml"));
    let ids: Vec<_> = (0..235).map(|i| format!("saved-{i}")).collect();
    let document = format!("version=1\n{}",ids.iter().map(|id|format!("[[connection]]\nid='{id}'\nnickname='{id}'\nkind='sftp'\nhost='host'\nport=22\nusername='user'\n")).collect::<String>());
    fs::write(connections.path(), document).unwrap();
    f.ws.set_connection_store(connections.clone());
    let preview = f.start(FavoritesImportSource::Gtk, "sftp://user@host/path Remote\n");
    let window = f.ready(&preview);
    let candidate = window.candidates[0].id.clone();
    assert_eq!(
        window.candidates[0].matching_connection_count,
        ids.len() as u64
    );
    fs::remove_file(connections.path()).unwrap();
    fs::remove_file(f.root.path().join("source")).unwrap();
    let mut observed = Vec::new();
    while observed.len() < ids.len() {
        let QueryResult::FavoritesImportConnectionMatches(page) = f
            .query(Query::FavoritesImportConnectionMatches {
                preview: preview.clone(),
                candidate: candidate.clone(),
                offset: observed.len() as u64,
                len: 200,
            })
            .unwrap()
        else {
            panic!("matches")
        };
        assert!(page.ids.len() <= 200);
        assert_eq!(page.total, ids.len() as u64);
        observed.extend(page.ids);
    }
    assert_eq!(observed, ids);
    for len in [0, 500] {
        assert_eq!(
            f.query(Query::FavoritesImportConnectionMatches {
                preview: preview.clone(),
                candidate: candidate.clone(),
                offset: 0,
                len
            })
            .unwrap_err()
            .kind,
            kind(FavoritesInterchangeError::LimitExceeded {
                bound: FavoritesImportBound::PreviewWindow,
                limit: 200
            })
        );
    }
}

#[test]
fn f9_shared_catalog_reports_live_store_preview_and_per_source_platform_availability() {
    let mut f = Fixture::new();
    let QueryResult::Commands(commands) = f.query(Query::Commands { query: None }).unwrap() else {
        panic!("commands")
    };
    let preview = commands
        .iter()
        .find(|c| c.id == "hotlist.import.preview")
        .unwrap();
    assert!(preview.unavailable_reason.is_none());
    assert!(preview.bindings.is_empty());
    let wire = serde_json::to_value(preview).unwrap();
    let sources = wire["favorites_import_sources"]
        .as_array()
        .expect("bounded source metadata");
    assert_eq!(sources.len(), 5);
    for source in sources {
        if source["source"] != "explorer" {
            assert!(source["unavailable_reason"].is_null());
        }
    }
    assert!(commands
        .iter()
        .find(|c| c.id == "hotlist.import.apply")
        .unwrap()
        .unavailable_reason
        .is_some());
    for term in [
        "favorites",
        "bookmarks",
        "hotlist",
        "import",
        "total commander",
        "double commander",
        "quick access",
    ] {
        let QueryResult::Commands(found) = f
            .query(Query::Commands {
                query: Some(term.into()),
            })
            .unwrap()
        else {
            panic!("search")
        };
        assert!(
            found.iter().any(|c| c.id == "hotlist.import.preview"),
            "{term}"
        );
    }
    #[cfg(not(windows))]
    {
        let explorer = sources.iter().find(|s| s["source"] == "explorer").unwrap();
        let error = FavoritesInterchangeError::SourceUnavailable {
            source: FavoritesImportSource::Explorer,
            platform: "Windows".into(),
        };
        assert_eq!(
            explorer["unavailable_reason"],
            serde_json::to_value(&error).unwrap()
        );
        assert_eq!(
            f.exec(
                "hotlist.import.preview",
                serde_json::json!({"source":"explorer"})
            )
            .unwrap_err()
            .kind,
            kind(error)
        );
    }
}

#[test]
fn f9_interchange_argument_rejections_never_echo_untrusted_fields_or_values() {
    let mut f = Fixture::new();
    let secret = "raw-argument-private";
    let payload = format!("sftp://user:{secret}@host/path");
    let registry = build_registry().unwrap();
    for (id, args) in [
        (
            "hotlist.import.preview",
            serde_json::json!({"source":payload}),
        ),
        (
            "hotlist.import.preview",
            serde_json::json!({"source":"gtk",payload.clone():"value"}),
        ),
        (
            "hotlist.import.apply",
            serde_json::json!({"preview":"import:a","expected_revision":"invalid","select":payload}),
        ),
        (
            "hotlist.import.cancel",
            serde_json::json!({"preview":{payload.clone():"value"}}),
        ),
        (
            "hotlist.export",
            serde_json::json!({"format":payload,"path":"/safe"}),
        ),
    ] {
        let error = f.exec(id, args.clone()).unwrap_err();
        assert!(
            !format!("{error:?}").contains(secret),
            "wire argument failure leaked a secret"
        );
        let error = registry.dispatch(&mut f.ws, id, args.clone()).unwrap_err();
        assert!(
            !format!("{error:?}").contains(secret),
            "registry argument failure leaked a secret"
        );
        let error = registry.validate_args(id, &args).unwrap_err();
        assert!(
            !format!("{error:?}").contains(secret),
            "host preparation validation leaked a secret"
        );
    }
}

#[test]
fn f9_shared_store_failures_are_typed_and_unavailable_in_the_catalog() {
    let mut f = Fixture::new();
    let registry = build_registry().unwrap();
    let keymap = default_keymap().unwrap();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(FakeVfs::builder().build()));
    let mut missing = Workspace::new(mounts, VPath::root(), VPath::root()).unwrap();
    let source = f.root.path().join("source");
    fs::write(&source, "file:///tmp/path Name\n").unwrap();
    let preview_args = serde_json::json!({"source":"gtk","path":source});
    let cmd = Command::Execute {
        id: "hotlist.import.preview".into(),
        args: preview_args.clone(),
        binding_chord: None,
    };
    assert_eq!(
        handle_command(&mut missing, &registry, cmd.clone())
            .unwrap_err()
            .kind,
        kind(FavoritesInterchangeError::NoStore)
    );
    for (id, args) in [
        (
            "hotlist.import.apply",
            serde_json::json!({"preview":"import:c0000000000000000","expected_revision":"0:0000000000000000"}),
        ),
        (
            "hotlist.export",
            serde_json::json!({"format":"quickthorn","path":f.root.path().join("export.toml")}),
        ),
    ] {
        assert_eq!(
            handle_command(
                &mut missing,
                &registry,
                Command::Execute {
                    id: id.into(),
                    args,
                    binding_chord: None
                }
            )
            .unwrap_err()
            .kind,
            kind(FavoritesInterchangeError::NoStore)
        );
    }
    let QueryResult::Commands(commands) = handle_query(
        Some(&mut missing),
        &registry,
        &keymap,
        Query::Commands {
            query: Some("import".into()),
        },
    )
    .unwrap() else {
        panic!("commands")
    };
    assert!(commands
        .iter()
        .find(|c| c.id == "hotlist.import.preview")
        .unwrap()
        .unavailable_reason
        .as_ref()
        .unwrap()
        .contains("No favorites store"));
    let broken = f.ws.hotlist_store().unwrap().path().to_path_buf();
    fs::create_dir(&broken).unwrap();
    assert!(f
        .ws
        .attach_hotlist_store(FavoriteStore::at(&broken))
        .is_err());
    assert_eq!(
        f.exec("hotlist.import.preview", preview_args)
            .unwrap_err()
            .kind,
        kind(FavoritesInterchangeError::StoreLoadFailed)
    );
    let QueryResult::Commands(commands) = f.query(Query::Commands { query: None }).unwrap() else {
        panic!("commands")
    };
    assert!(commands
        .iter()
        .find(|c| c.id == "hotlist.import.preview")
        .unwrap()
        .unavailable_reason
        .as_ref()
        .unwrap()
        .contains("could not be loaded"));
}

#[test]
fn f9_standalone_command_metadata_requires_a_live_workspace_for_interchange() {
    let QueryResult::Commands(commands) = handle_query(
        None,
        &build_registry().unwrap(),
        &default_keymap().unwrap(),
        Query::Commands { query: None },
    )
    .unwrap() else {
        panic!("commands")
    };
    for id in [
        "hotlist.import.preview",
        "hotlist.import.apply",
        "hotlist.import.cancel",
        "hotlist.export",
    ] {
        assert!(
            commands
                .iter()
                .find(|c| c.id == id)
                .unwrap()
                .unavailable_reason
                .is_some(),
            "{id} needs a live workspace"
        );
    }
}

#[test]
fn f9_cancel_stays_available_when_the_store_becomes_unreadable() {
    let mut f = Fixture::new();
    let preview = f.start(FavoritesImportSource::Gtk, "file:///tmp/path Name\n");
    assert_eq!(f.ready(&preview).state, FavoritesImportState::Ready);
    let store = f.ws.hotlist_store().unwrap().clone();
    let broken = "not a favorites document";
    fs::write(store.path(), broken).unwrap();
    assert!(f.ws.attach_hotlist_store(store.clone()).is_err());
    let QueryResult::Commands(commands) = f.query(Query::Commands { query: None }).unwrap() else {
        panic!("commands")
    };
    assert!(commands
        .iter()
        .find(|c| c.id == "hotlist.import.cancel")
        .unwrap()
        .unavailable_reason
        .is_none());
    f.exec(
        "hotlist.import.cancel",
        serde_json::json!({"preview":preview}),
    )
    .unwrap();
    assert_eq!(fs::read_to_string(store.path()).unwrap(), broken);
    assert_eq!(
        f.query(Query::FavoritesImportPreview {
            preview: preview.clone(),
            offset: 0,
            len: 50,
            status: None
        })
        .unwrap_err()
        .kind,
        kind(FavoritesInterchangeError::StalePreview { preview })
    );
}
