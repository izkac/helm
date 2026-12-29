//! Cached transfer resolution through the public query decoder and dispatch.
#![allow(clippy::expect_used)]
use quickthorn_api::{ApiErrorKind, FavoriteRecord, FavoriteTarget, PaneSide};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn record(n: usize, path: &str) -> FavoriteRecord {
    FavoriteRecord {
        id: format!("f{n}"),
        name: "Destination".into(),
        place: quickthorn_api::FavoritePlace::Folder(
            favorite_local_target(&VPath::parse(path).expect("path")).into(),
        ),
        group_id: None,
        alias: None,
        quick_key: None,
    }
}

fn fixture(
    records: Vec<FavoriteRecord>,
) -> (tempfile::TempDir, Workspace, Arc<FakeVfs>, FavoriteStore) {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
    }
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: records,
        })
        .expect("document"),
    )
    .expect("seed");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/active")
            .dir("/other")
            .file("/active/selected", 9)
            .file("/other/selected", 9)
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut workspace = Workspace::new(
        mounts,
        VPath::parse("/active").expect("path"),
        VPath::parse("/other").expect("path"),
    )
    .expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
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
        assert!(session.is_complete());
    }
    workspace
        .attach_hotlist_store(store.clone())
        .expect("attach");
    for side in [PaneSide::Left, PaneSide::Right] {
        workspace.set_active_side(side);
        workspace.select_all().expect("select fixture entries");
        assert!(!workspace
            .column(side)
            .active()
            .file()
            .expect("file")
            .selection()
            .is_empty());
    }
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    (dir, workspace, vfs, store)
}

fn query(
    workspace: Option<&mut Workspace>,
    name: &str,
    args: Value,
) -> Result<Value, quickthorn_api::ApiError> {
    let query = serde_json::from_value(json!({name:{"query":args}}))
        .expect("real query decoder accepts transfer destination resolution");
    let result = quickthorn_core::handle_query(
        workspace,
        &quickthorn_core::build_registry().expect("registry"),
        &quickthorn_core::default_keymap().expect("keymap"),
        query,
    )?;
    Ok(serde_json::to_value(result).expect("wire result"))
}

fn resolve(
    workspace: &mut Workspace,
    input: Value,
    generation: u64,
) -> Result<Value, quickthorn_api::ApiError> {
    Ok(query(
        Some(workspace),
        "ResolveTransferDestination",
        json!({"input":input,"context":null,"generation":generation}),
    )?["TransferDestination"]
        .clone())
}

fn search_args(mode: &str) -> Value {
    json!({"mode":mode,"source":"favorites","text":"Destination","len":20,"generation":7})
}

#[test]
fn resolution_dispatch_returns_exact_lossless_text_and_does_no_work() {
    let favorite = record(0, "/100% literal/\u{10c}aj Archive");
    let target = favorite.folder_target().expect("folder").clone();
    let (_dir, mut ws, vfs, store) = fixture(vec![favorite]);
    let before = ws.session_snapshot();
    let queue = ws.engine().map(|engine| engine.jobs().len());
    std::fs::write(store.path(), "broken TOML [").expect("prove no store refresh");
    for generation in [7, 8] {
        let result = resolve(&mut ws, json!({"kind":"favorite","id":"f0"}), generation)
            .expect("resolve favorite");
        assert_eq!(result["generation"], generation);
        assert_eq!(result["favorite_id"], "f0");
        assert!(result["result_id"].is_null());
        let destination: quickthorn_api::FolderTransferDestination =
            serde_json::from_value(result["destination"].clone()).expect("typed destination");
        assert_eq!(destination.target, target);
        assert_eq!(
            destination.availability,
            quickthorn_api::FolderDestinationAvailability::Available
        );
        assert_eq!(
            destination.editable_text,
            Some(format!(
                "/100% literal/\u{10c}aj Archive{}",
                std::path::MAIN_SEPARATOR
            ))
        );
    }
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(ws.engine().map(|engine| engine.jobs().len()), queue);
    assert_eq!(ws.connection_attempts().retained_count(), 0);
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
    assert_eq!(
        std::fs::read(store.path()).expect("store"),
        b"broken TOML ["
    );
}

#[test]
fn search_result_resolves_current_complete_candidates_including_zero_length_pages() {
    let records: Vec<_> = (0..45).map(|n| record(n, &format!("/dest-{n}"))).collect();
    let wanted = records.last().expect("last fixture").clone();
    let (_dir, mut ws, vfs, _) = fixture(records);
    for mode in ["browse", "destination"] {
        let original = search_args(mode);
        let page = query(Some(&mut ws), "FolderSearch", original.clone()).expect("search")
            ["FolderSearch"]
            .clone();
        assert!(page["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .all(|row| row["id"] != wanted.id));
        let mut unpaged_input = original;
        unpaged_input["offset"] = json!(u64::MAX);
        unpaged_input["len"] = json!(0);
        unpaged_input["expected_revision"] = page["revision"].clone();
        let result = resolve(&mut ws, json!({"kind":"search_result","id":wanted.id,"query":unpaged_input,"revision":page["revision"]}), 7).expect("full ranked ID lookup");
        assert_eq!(result["result_id"], wanted.id);
        assert_eq!(result["favorite_id"], wanted.id);
        assert_eq!(
            result["destination"]["target"],
            serde_json::to_value(wanted.folder_target().expect("folder")).expect("target")
        );
    }
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
}

#[test]
fn result_identity_generation_revisions_and_query_limits_are_checked() {
    let (_dir, mut ws, _, _) = fixture(vec![record(0, "/destination")]);
    let original = search_args("destination");
    let page = query(Some(&mut ws), "FolderSearch", original.clone()).expect("search")
        ["FolderSearch"]
        .clone();
    let input =
        json!({"kind":"search_result","id":"f0","query":original,"revision":page["revision"]});
    for (field, value) in [("revision", json!("stale")), ("id", json!("absent"))] {
        let mut invalid = input.clone();
        invalid[field] = value;
        assert_eq!(
            resolve(&mut ws, invalid, 7).expect_err("stale").kind,
            ApiErrorKind::FolderTargetStale
        );
    }
    assert_eq!(
        resolve(&mut ws, input.clone(), 8)
            .expect_err("generation")
            .kind,
        ApiErrorKind::FolderTargetStale
    );
    let mut mismatch = input.clone();
    mismatch["query"]["expected_revision"] = json!("different");
    assert_eq!(
        resolve(&mut ws, mismatch, 7)
            .expect_err("expected revision")
            .kind,
        ApiErrorKind::FolderTargetStale
    );
    let mut changed = input.clone();
    changed["query"]["text"] = json!("other");
    assert_eq!(
        resolve(&mut ws, changed, 7)
            .expect_err("changed query")
            .kind,
        ApiErrorKind::FolderTargetStale
    );
    for (field, value, expected) in [
        (
            "len",
            json!(u32::MAX),
            ApiErrorKind::FavoriteLimit {
                field: "window".into(),
                max: 20,
            },
        ),
        (
            "text",
            json!("\u{e9}".repeat(513)),
            ApiErrorKind::FavoriteLimit {
                field: "query".into(),
                max: 1024,
            },
        ),
    ] {
        let mut invalid = input.clone();
        invalid["query"][field] = value;
        assert_eq!(
            resolve(&mut ws, invalid, 7)
                .expect_err("bounds before cached helper")
                .kind,
            expected
        );
    }
    let mut invalid = input;
    invalid["query"]["source"] = json!("all");
    assert!(
        matches!(resolve(&mut ws, invalid, 7).expect_err("source").kind, ApiErrorKind::FavoriteValidation { field, .. } if field == "source")
    );
    assert_eq!(
        resolve(&mut ws, json!({"kind":"favorite","id":"missing"}), 7)
            .expect_err("unknown ID")
            .kind,
        ApiErrorKind::FavoriteNotFound
    );
    assert_eq!(
        query(
            None,
            "ResolveTransferDestination",
            json!({"input":{"kind":"favorite","id":"f0"},"context":null,"generation":7})
        )
        .expect_err("workspace")
        .kind,
        ApiErrorKind::NoWorkspace
    );
}

#[test]
fn explicit_paths_keep_context_checks_and_unavailable_targets_keep_their_identity() {
    let (_dir, mut ws, _, _) = fixture(vec![]);
    let result = resolve(&mut ws, json!({"kind":"path","text":"/abs/one/../two"}), 3)
        .expect("explicit path");
    assert_eq!(
        result["destination"]["editable_text"],
        format!("/abs/two{}", std::path::MAIN_SEPARATOR)
    );
    assert!(resolve(&mut ws, json!({"kind":"path","text":"../relative"}), 3).is_err());
    let context = ws.capture_folder_context(Some(PaneSide::Left));
    let result = query(
        Some(&mut ws),
        "ResolveTransferDestination",
        json!({"input":{"kind":"path","text":"../relative"},"context":context,"generation":3}),
    )
    .expect("captured relative");
    assert_eq!(
        result["TransferDestination"]["destination"]["editable_text"],
        format!("/relative{}", std::path::MAIN_SEPARATOR)
    );
    let mut stale = context;
    stale.source.route_generation = stale.source.route_generation.wrapping_add(1);
    assert_eq!(
        query(
            Some(&mut ws),
            "ResolveTransferDestination",
            json!({"input":{"kind":"path","text":"../relative"},"context":stale,"generation":3})
        )
        .expect_err("stale captured folder")
        .kind,
        ApiErrorKind::FolderTargetStale
    );
    for target in [
        FavoriteTarget::UnresolvedLegacy {
            path: "old".into(),
            reason: "Choose a folder".into(),
        },
        FavoriteTarget::SavedConnection {
            connection_id: "forgotten".into(),
            relative_path: "deep".into(),
        },
    ] {
        let result = resolve(
            &mut ws,
            json!({"kind":"target","target":target,"source":"favorites"}),
            3,
        )
        .expect("availability data");
        assert_eq!(
            result["destination"]["target"],
            serde_json::to_value(&target).expect("target")
        );
        assert_eq!(
            result["destination"]["availability"]["kind"],
            "needs_repair"
        );
        assert!(result["destination"]["editable_text"].is_null());
    }
    for path in [
        "/bad\nname".to_owned(),
        format!("/{}", "\u{e9}".repeat(512)),
    ] {
        let target = favorite_local_target(&VPath::parse(&path).expect("path"));
        let result = resolve(
            &mut ws,
            json!({"kind":"target","target":target,"source":"favorites"}),
            3,
        )
        .expect("unrepresentable data");
        assert_eq!(
            result["destination"]["availability"]["kind"],
            "not_representable"
        );
        assert!(result["destination"]["editable_text"].is_null());
    }
}
