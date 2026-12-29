//! Full-collection cached ranking and typed folder identities.
#![allow(clippy::expect_used)]
use quickthorn_api::{FavoriteGroup, FavoriteRecord, PaneSide};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn record(n: usize, name: &str, path: &str) -> FavoriteRecord {
    FavoriteRecord {
        id: format!("f{n}"),
        name: name.into(),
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
    groups: Vec<FavoriteGroup>,
) -> (tempfile::TempDir, Workspace, Arc<FakeVfs>, FavoriteStore) {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
        group: Vec<FavoriteGroup>,
    }
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: records,
            group: groups,
        })
        .expect("document"),
    )
    .expect("seed");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/active")
            .dir("/other")
            .file("/active/chosen.txt", 7)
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
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    (dir, workspace, vfs, store)
}

fn args(text: &str, generation: u64) -> Value {
    json!({"mode":"destination","source":"favorites","len":20,"text":text,"generation":generation})
}

fn search(workspace: &mut Workspace, args: Value) -> Result<Value, quickthorn_api::ApiError> {
    let query = serde_json::from_value(json!({"FolderSearch":{"query":args}}))
        .expect("destination mode is accepted by the real query decoder");
    let result = quickthorn_core::handle_query(
        Some(workspace),
        &quickthorn_core::build_registry().expect("registry"),
        &quickthorn_core::default_keymap().expect("keymap"),
        query,
    )?;
    Ok(serde_json::to_value(result).expect("wire result")["FolderSearch"].clone())
}

#[test]
fn destination_runtime_searches_all_groups_without_io_and_echoes_generation() {
    let mut records: Vec<_> = (0..1000)
        .map(|n| record(n, "src", &format!("/client-{n}/src")))
        .collect();
    let expected = records.last().expect("last fixture").id.clone();
    records.last_mut().expect("last").group_id = Some("clients".into());
    let (_dir, mut ws, vfs, store) = fixture(
        records,
        vec![FavoriteGroup {
            id: "clients".into(),
            name: "Customers".into(),
        }],
    );
    let before = ws.session_snapshot();
    let bytes = std::fs::read(store.path()).expect("store");
    std::fs::write(store.path(), "broken TOML [").expect("prove cache only");
    let page = search(&mut ws, args("customers client-999 src", 37)).expect("search");
    assert_eq!(page["total"], 1);
    assert_eq!(page["rows"][0]["favorite_id"], expected);
    assert_eq!(
        page["rows"][0]["destination"]["availability"]["kind"],
        "available"
    );
    assert_eq!(
        page["rows"][0]["destination"]["editable_text"],
        format!("/client-999/src{}", std::path::MAIN_SEPARATOR)
    );
    assert_eq!(page["generation"], 37);
    assert_eq!(page["mode"], "destination");
    assert_eq!(page["path_input"], false);
    let next_generation =
        search(&mut ws, args("customers client-999 src", 38)).expect("new generation");
    assert_eq!(next_generation["generation"], 38);
    assert_eq!(next_generation["revision"], page["revision"]);
    assert_eq!(ws.session_snapshot(), before);
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
    assert_eq!(ws.connection_attempts().retained_count(), 0);
    assert_eq!(
        std::fs::read(store.path()).expect("unchanged"),
        b"broken TOML ["
    );
    assert!(!bytes.is_empty());
}

#[test]
fn destination_direct_ranking_never_falls_back_and_empty_or_paths_are_not_suggestions() {
    let mut exact = record(0, "Different", "/exact");
    exact.alias = Some("Src".into());
    let (_dir, mut ws, _, _) = fixture(
        vec![
            record(2, "source", "/fuzzy"),
            record(1, "src-extra", "/prefix"),
            exact,
        ],
        vec![],
    );
    let page = search(&mut ws, args("sRc", 1)).expect("rank");
    assert_eq!(
        page["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| row["id"].as_str().expect("id"))
            .collect::<Vec<_>>(),
        ["f0", "f1"]
    );
    for text in ["sue", "", "  "] {
        let page = search(&mut ws, args(text, 2)).expect("no suggestions");
        assert_eq!(page["total"], 0);
        assert_eq!(page["path_input"], false);
    }
    for text in [
        "/srv/data",
        "~/notes",
        "sftp://host/data",
        "smb://host/share",
        "C:\\Data",
        "../folder",
    ] {
        let page = search(&mut ws, args(text, 3)).expect("path");
        assert_eq!(page["total"], 0);
        assert_eq!(page["path_input"], true, "{text}");
    }
    assert_eq!(
        search(&mut ws, args("Different", 4)).expect("plain label")["total"],
        1
    );
}

#[test]
fn destination_limits_paging_conflicts_and_workspace_errors_are_typed() {
    let records: Vec<_> = (0..45)
        .map(|n| record(n, "same", &format!("/case-{n}")))
        .collect();
    let expected_total = records.len();
    let expected_next_id = records[20].id.clone();
    let (_dir, mut ws, _, _) = fixture(records, vec![]);
    let first = search(&mut ws, args("same", 1)).expect("first");
    assert_eq!(first["rows"].as_array().expect("rows").len(), 20);
    assert_eq!(first["total"], expected_total);
    assert_eq!(first["more"], true);
    let mut next = args("same", 2);
    next["offset"] = json!(20);
    next["expected_revision"] = first["revision"].clone();
    assert_eq!(
        search(&mut ws, next).expect("next")["rows"][0]["id"],
        expected_next_id
    );
    let mut invalid = args("same", 3);
    invalid["len"] = json!(u32::MAX);
    assert!(
        matches!(search(&mut ws,invalid).expect_err("window limit").kind,quickthorn_api::ApiErrorKind::FavoriteLimit{field,max:20} if field=="window")
    );
    let mut invalid = args("same", 3);
    invalid["source"] = json!("all");
    assert!(
        matches!(search(&mut ws,invalid).expect_err("source").kind,quickthorn_api::ApiErrorKind::FavoriteValidation{field,..} if field=="source")
    );
    assert!(
        matches!(search(&mut ws,args(&"\u{e9}".repeat(513),3)).expect_err("query limit").kind,quickthorn_api::ApiErrorKind::FavoriteLimit{field,max:1024} if field=="query")
    );
    let mut stale = args("changed", 4);
    stale["expected_revision"] = first["revision"].clone();
    assert_eq!(
        search(&mut ws, stale).expect_err("conflict").kind,
        quickthorn_api::ApiErrorKind::FavoriteConflict
    );
    let query =
        serde_json::from_value(json!({"FolderSearch":{"query":args("same",5)}})).expect("query");
    assert_eq!(
        quickthorn_core::handle_query(
            None,
            &quickthorn_core::build_registry().expect("registry"),
            &quickthorn_core::default_keymap().expect("keymap"),
            query
        )
        .expect_err("workspace")
        .kind,
        quickthorn_api::ApiErrorKind::NoWorkspace
    );
}

#[test]
fn destination_rows_preserve_repair_and_lossless_text_unavailability() {
    let mut legacy = record(0, "repair", "/unused");
    legacy.place = quickthorn_api::FavoritePlace::Folder(
        quickthorn_api::FavoriteTarget::UnresolvedLegacy {
            path: "old".into(),
            reason: "Choose a folder".into(),
        }
        .into(),
    );
    let mut forgotten = record(1, "repair", "/unused");
    forgotten.place = quickthorn_api::FavoritePlace::Folder(
        quickthorn_api::FavoriteTarget::SavedConnection {
            connection_id: "forgotten".into(),
            relative_path: "deep".into(),
        }
        .into(),
    );
    let controls = record(2, "repair", "/bad\nname");
    let (_dir, mut ws, _, _) = fixture(vec![legacy, forgotten, controls], vec![]);
    let page = search(&mut ws, args("repair", 1)).expect("availability");
    let rows = page["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 3);
    for row in &rows[..2] {
        assert_eq!(row["destination"]["availability"]["kind"], "needs_repair");
        assert!(row["destination"]["editable_text"].is_null());
    }
    assert_eq!(
        rows[2]["destination"]["availability"]["kind"],
        "not_representable"
    );
    assert!(rows[2]["destination"]["editable_text"].is_null());
}

#[test]
fn drop_menu_hotlist_pages_and_visible_destinations_are_cached_observations() {
    const PAGE_LEN: u32 = 50;
    let page_len = PAGE_LEN as usize;
    let records: Vec<_> = (0..page_len * 2 + 7)
        .rev()
        .map(|n| {
            let mut favorite = record(n, &format!("Choice {n:03}"), &format!("/menu-{n}"));
            favorite.group_id = Some("work".into());
            favorite
        })
        .collect();
    let groups = vec![FavoriteGroup {
        id: "work".into(),
        name: "Work".into(),
    }];
    let (dir, mut ws, vfs, store) = fixture(records.clone(), groups.clone());
    ws.select_all().expect("retain a nonempty selection");
    assert!(!ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("left file pane")
        .selection()
        .is_empty());
    let engine = Arc::new(
        quickthorn_ops::Engine::open(
            ws.vfs_provider(),
            quickthorn_ops::Journal::open(dir.path().join("queue.jsonl")).expect("journal"),
            ws.job_event_sink(),
        )
        .expect("engine"),
    );
    ws.attach_engine(engine.clone());
    let before = ws.session_snapshot();
    let selections = [PaneSide::Left, PaneSide::Right].map(|side| {
        ws.column(side)
            .active()
            .file()
            .expect("file pane")
            .selection()
            .clone()
    });
    let registry = quickthorn_core::build_registry().expect("registry");
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    let wire_query = |workspace: &mut Workspace, request: Value| {
        let query = serde_json::from_value(request).expect("public query decoder");
        serde_json::to_value(
            quickthorn_core::handle_query(Some(workspace), &registry, &keymap, query)
                .expect("public query dispatch"),
        )
        .expect("wire result")
    };
    let history_before =
        [PaneSide::Left, PaneSide::Right].map(|side| ws.column(side).active().history().clone());
    let queue_before = wire_query(&mut ws, json!("QueueSummary"));
    let connection_before = (
        ws.connection_attempts().retained_count(),
        ws.connection_attempts().pending_count(),
        ws.connection_attempts().generation(),
        ws.connection_attempts().evicted_terminal_count(),
    );
    let corrupt_store = b"broken TOML [";
    std::fs::write(store.path(), corrupt_store).expect("corrupt only after hydration");

    let forward: Vec<_> = records
        .chunks(page_len)
        .enumerate()
        .map(|(page, _)| page * page_len)
        .collect();
    let offsets: Vec<_> = forward
        .iter()
        .copied()
        .chain(forward.iter().rev().skip(1).copied())
        .collect();
    let mut revision = Value::Null;
    let mut generation = 0;
    for offset in offsets {
        let page = wire_query(
            &mut ws,
            json!({"Hotlist":{"offset":offset,"len":PAGE_LEN,"expected_revision":revision}}),
        )["Hotlist"]
            .clone();
        if revision.is_null() {
            revision = page["revision"].clone();
        }
        assert_eq!(page["revision"], revision);
        assert_eq!(page["offset"], offset);
        assert_eq!(page["total"], records.len());
        assert!(
            page["diagnostic"].is_null(),
            "hover must not refresh the corrupt store"
        );
        assert_eq!(page["mutations_available"], true);
        assert_eq!(
            page["groups"],
            serde_json::to_value(&groups).expect("groups")
        );
        let expected = &records[offset..(offset + page_len).min(records.len())];
        let rows = page["entries"].as_array().expect("bounded entries");
        assert_eq!(rows.len(), expected.len());
        assert!(rows.len() <= page_len);
        for (row, favorite) in rows.iter().zip(expected) {
            assert_eq!(row["id"], favorite.id, "saved order, not label ranking");
            assert_eq!(row["name"], favorite.name);
            assert_eq!(row["group_id"], "work");
            generation += 1;
            let resolved = wire_query(
                &mut ws,
                json!({"ResolveTransferDestination":{"query":{"input":{"kind":"favorite","id":row["id"]},"generation":generation}}}),
            )["TransferDestination"]
                .clone();
            assert_eq!(resolved["generation"], generation);
            assert_eq!(resolved["favorite_id"], favorite.id);
            assert_eq!(resolved["destination"]["target"], row["target"]);
            assert_eq!(
                resolved["destination"]["target"],
                serde_json::to_value(favorite.folder_target().expect("folder"))
                    .expect("saved target")
            );
            assert_eq!(resolved["destination"]["availability"]["kind"], "available");
            assert_eq!(
                resolved["destination"]["editable_text"],
                format!(
                    "/menu-{}{}",
                    favorite.id.strip_prefix('f').expect("fixture identity"),
                    std::path::MAIN_SEPARATOR
                )
            );
        }
        assert!(
            vfs.fault_reports()
                .iter()
                .all(|report| report.calls_seen == 0),
            "menu observations must not list, stat or read"
        );
    }

    assert_eq!(ws.session_snapshot(), before, "panes, tabs and routes");
    for (index, side) in [PaneSide::Left, PaneSide::Right].into_iter().enumerate() {
        let tab = ws.column(side).active();
        assert_eq!(
            tab.file().expect("file pane").selection(),
            &selections[index]
        );
        assert_eq!(tab.history(), &history_before[index]);
    }
    assert_eq!(wire_query(&mut ws, json!("QueueSummary")), queue_before);
    assert!(engine.jobs().is_empty(), "hovering never submits a job");
    assert_eq!(
        (
            ws.connection_attempts().retained_count(),
            ws.connection_attempts().pending_count(),
            ws.connection_attempts().generation(),
            ws.connection_attempts().evicted_terminal_count(),
        ),
        connection_before
    );
    assert_eq!(ws.hotlist().entries(), records);
    assert_eq!(
        std::fs::read(store.path()).expect("store bytes"),
        corrupt_store
    );
    let reports = vfs.fault_reports();
    assert_eq!(
        reports.len(),
        [OpKind::List, OpKind::Metadata, OpKind::Read].len()
    );
    assert!(reports.iter().all(|report| report.calls_seen == 0));
}
