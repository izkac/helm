#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! End-to-end core tests for Trash route browsing, bounded inventory,
//! session persistence, command registry, route dispatch, and queued jobs
//! (Tasks 3.1, 3.2, 4.1, 4.2).

use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use quickthorn_api::{
    ApiErrorKind, Command, ConflictPolicy, ItemFailureKind, JobState, PaneRoute, PaneSide, Query,
    QueryResult, TabId, TrashCapture, TrashEmptyArgs, TrashOpenArgs, TrashPlatformSupport,
    TrashPurgeArgs, TrashRestoreArgs, TrashRestoreToArgs, TrashSort, TrashSortField,
    TrashSourceState as ApiSourceState, TrashWindow,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, phase2a_commands, SessionStore,
    Settings, SettingsStore, Workspace,
};
use quickthorn_ops::Engine;
use quickthorn_platform::opener::FakeOpener;
use quickthorn_platform::trash::{
    FakeSeedItem, FakeTrash, Trash, TrashEnumerateOptions, TrashEnumerationOutcome, TrashError,
    TrashInventory, TrashInventoryItem, TrashItemKey, TrashItemKind, TrashMoveOutcome,
    TrashSourceState, TrashSourceStatus,
};
use quickthorn_testkit::{hostile_lossy_alias_pair, FakeVfs, InjectedRestoreFault, TrashFixture};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;

fn vp(raw: &str) -> VPath {
    VPath::parse(raw).expect("valid vpath")
}

fn local_vpath(path: &Path) -> VPath {
    VPath::from_os_path(path).expect("local os path to vpath")
}

fn fake_vfs_workspace(vfs: FakeVfs, left: &str, right: &str) -> Workspace {
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    Workspace::new(table, vp(left), vp(right)).expect("workspace opens")
}

fn local_workspace_with_engine(
    left: &Path,
    right: &Path,
    trash: Arc<FakeTrash>,
) -> (Workspace, Arc<Engine>) {
    let table = MountTable::platform_local();
    let mut ws = Workspace::new(table, local_vpath(left), local_vpath(right))
        .expect("local workspace opens");
    let sink = ws.job_event_sink();
    let engine = Arc::new(Engine::new(ws.vfs_provider(), sink).with_trash(trash));
    ws.attach_engine(Arc::clone(&engine));
    (ws, engine)
}

fn query_trash(
    ws: &mut Workspace,
    pane: PaneSide,
    tab: TabId,
    offset: u64,
    len: u32,
) -> Result<TrashWindow, quickthorn_api::ApiError> {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let res = handle_query(
        Some(ws),
        &registry,
        &keymap,
        Query::TrashWindow {
            pane,
            tab,
            offset,
            len,
            sort: None,
            filter: None,
        },
    )?;
    match res {
        QueryResult::TrashWindow(window) => Ok(window),
        other => panic!("expected TrashWindow, got {other:?}"),
    }
}

fn capture_of(window: &TrashWindow) -> TrashCapture {
    TrashCapture {
        pane: window.pane,
        tab: window.tab,
        inventory_generation: window.generation,
        selection_revision: window.selection_revision,
    }
}

#[test]
fn open_trash_switches_route_pushes_history_back_returns_and_not_a_location() {
    let vfs = FakeVfs::builder()
        .dir("/home")
        .dir("/home/u")
        .dir("/home/u/docs")
        .dir("/right")
        .build();
    let mut ws = fake_vfs_workspace(vfs, "/home/u/docs", "/right");
    let built = TrashFixture::builder()
        .foreign_file(
            "a",
            "a.txt",
            "/home/u/docs/a.txt",
            1_700_000_100,
            b"a".to_vec(),
        )
        .foreign_file(
            "b",
            "b.txt",
            "/home/u/docs/b.txt",
            1_700_000_200,
            b"b".to_vec(),
        )
        .build();
    ws.set_trash(built.trash.clone());
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");

    // Open Trash in the left pane.
    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "trash.open".into(),
            args: serde_json::to_value(TrashOpenArgs {
                pane: Some(PaneSide::Left),
            })
            .expect("serialize"),
            binding_chord: None,
        },
    )
    .expect("trash.open");

    let left_tab_id = ws.column(PaneSide::Left).active().id();
    assert!(ws
        .wait_trash_ready(left_tab_id, Duration::from_secs(5))
        .expect("wait"));
    assert!(matches!(
        ws.column(PaneSide::Left).active().route(),
        PaneRoute::Trash { .. }
    ));
    assert_eq!(
        ws.column(PaneSide::Right).active().route(),
        PaneRoute::file("/right")
    );

    // Trash is NOT registered as a Location.
    let QueryResult::Locations(locations) =
        handle_query(Some(&mut ws), &registry, &keymap, Query::Locations).expect("locations")
    else {
        panic!("expected Locations");
    };
    assert!(
        !locations.iter().any(|loc| {
            loc.id.to_lowercase().contains("trash") || loc.label.to_lowercase().contains("trash")
        }),
        "Trash must not be registered as a Location: {locations:?}"
    );

    // Select both rows, open a second tab, switch back -> selection persists without File listing.
    let key_a = built.key("a").expect("key a").as_str().to_owned();
    let key_b = built.key("b").expect("key b").as_str().to_owned();
    handle_command(
        &mut ws,
        &registry,
        Command::ToggleTrashSelect {
            pane: PaneSide::Left,
            tab: left_tab_id,
            key: key_a,
        },
    )
    .expect("select a");
    handle_command(
        &mut ws,
        &registry,
        Command::ToggleTrashSelect {
            pane: PaneSide::Left,
            tab: left_tab_id,
            key: key_b,
        },
    )
    .expect("select b");
    ws.new_tab(PaneSide::Left).expect("new tab");
    ws.prev_tab(PaneSide::Left).expect("switch back");
    let win = query_trash(&mut ws, PaneSide::Left, left_tab_id, 0, 64).expect("window");
    assert_eq!(win.selected_count, 2);
    assert!(ws.column(PaneSide::Left).active().file().is_err());

    // Back returns to /home/u/docs.
    ws.history_back().expect("back");
    assert_eq!(
        ws.column(PaneSide::Left).active().route(),
        PaneRoute::file("/home/u/docs")
    );
    // Forward returns to Trash.
    ws.history_forward().expect("forward");
    assert!(matches!(
        ws.column(PaneSide::Left).active().route(),
        PaneRoute::Trash { .. }
    ));
}

#[test]
fn ordinary_listing_locations_and_chrome_perform_zero_trash_io() {
    let vfs = FakeVfs::builder()
        .dir("/a")
        .file("/a/one.txt", 10)
        .dir("/b")
        .build();
    let mut ws = fake_vfs_workspace(vfs, "/a", "/b");
    let fake_trash = Arc::new(FakeTrash::new());
    ws.set_trash(fake_trash.clone());
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");

    let left_tab = ws.column(PaneSide::Left).active().id();
    let _ = handle_query(Some(&mut ws), &registry, &keymap, Query::Workspace).expect("ws");
    let _ = handle_query(Some(&mut ws), &registry, &keymap, Query::Locations).expect("loc");
    let _ = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::ListWindow {
            tab: left_tab,
            offset: 0,
            len: 64,
        },
    )
    .expect("list");
    let _ = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::PaneChrome { tab: left_tab },
    )
    .expect("chrome");

    assert_eq!(
        fake_trash.inventory_read_count(),
        0,
        "ordinary listing, locations, and chrome must perform zero trash reads"
    );
}

#[test]
fn stress_inventory_150k_bounds_to_100k_newest_and_enforces_window_limits() {
    let vfs = FakeVfs::builder().dir("/a").dir("/b").build();
    let mut ws = fake_vfs_workspace(vfs, "/a", "/b");
    let built = TrashFixture::stress(150_000, 42).build();
    ws.set_trash(built.trash.clone());

    ws.open_trash(TrashOpenArgs {
        pane: Some(PaneSide::Left),
    })
    .expect("open trash");
    let tab = ws.column(PaneSide::Left).active().id();
    assert!(ws
        .wait_trash_ready(tab, Duration::from_secs(30))
        .expect("ready"));

    // len == 0 returns counts only and empty rows.
    let count_only = query_trash(&mut ws, PaneSide::Left, tab, 0, 0).expect("count only");
    assert_eq!(count_only.total, 100_000);
    assert_eq!(count_only.total_seen, 150_000);
    assert!(count_only.truncated);
    assert!(count_only.rows.is_empty());

    // len == 257 returns typed bound error.
    let err = query_trash(&mut ws, PaneSide::Left, tab, 0, 257).expect_err("oversize refused");
    assert_eq!(
        err.kind,
        ApiErrorKind::WindowLenExceeded {
            requested: 257,
            max: 256,
        }
    );

    // First page is newest-first and retains the most recently deleted items.
    let page = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("first page");
    assert_eq!(page.rows.len(), 64);
    for pair in page.rows.windows(2) {
        assert!(
            pair[0].deleted_at_secs >= pair[1].deleted_at_secs,
            "default sort must be newest-first"
        );
    }

    // Verify retained minimum timestamp is strictly newer than the dropped oldest items
    // (150k spread uniformly over 8_640_000s -> keeping newest 2/3 drops bottom ~1/3).
    let tail = query_trash(&mut ws, PaneSide::Left, tab, 99_999, 1).expect("tail row");
    assert_eq!(tail.rows.len(), 1);
    let min_retained = tail.rows[0].deleted_at_secs.expect("timestamp");
    assert!(
        min_retained > 1_735_689_600 + 2_000_000,
        "retained oldest timestamp {min_retained} should be from the newest 100k slice"
    );

    // Truncated inventory refuses trash.empty with InventoryTruncated.
    let registry = build_registry().expect("registry");
    let empty_err = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "trash.empty".into(),
            args: serde_json::to_value(TrashEmptyArgs {
                capture: capture_of(&page),
                confirmed: true,
            })
            .expect("serialize"),
            binding_chord: None,
        },
    )
    .expect_err("truncated empty must refuse");
    assert_eq!(empty_err.kind, ApiErrorKind::InventoryTruncated);
}

#[test]
fn late_enumeration_after_leaving_trash_route_does_not_hijack_new_route() {
    let vfs = FakeVfs::builder().dir("/a").dir("/other").dir("/b").build();
    let mut ws = fake_vfs_workspace(vfs, "/a", "/b");
    let built = TrashFixture::builder()
        .foreign_file("x", "x.txt", "/a/x.txt", 1_700_000_100, b"x".to_vec())
        .build();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let entered_tx = Mutex::new(Some(entered_tx));
    let release_rx = Mutex::new(release_rx);
    built.trash.set_enumerate_hook(Some(Arc::new(move || {
        if let Some(tx) = entered_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
        let _ = release_rx
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5));
    })));
    ws.set_trash(built.trash.clone());
    let events = ws.subscribe();

    ws.open_trash(TrashOpenArgs {
        pane: Some(PaneSide::Left),
    })
    .expect("open trash");
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("worker entered enumerate");

    // Leave Trash before enumeration finishes.
    ws.navigate(PaneSide::Left, vp("/other"))
        .expect("navigate away");
    let _ = release_tx.send(());
    std::thread::sleep(Duration::from_millis(50));

    assert_eq!(
        ws.column(PaneSide::Left).active().route(),
        PaneRoute::file("/other")
    );
    assert!(ws.column(PaneSide::Left).active().file().is_ok());
    let late_trash_events: Vec<_> = events
        .drain()
        .into_iter()
        .filter(|e| matches!(e, quickthorn_core::TaggedEvent::TrashUpdated { .. }))
        .collect();
    assert!(
        late_trash_events.is_empty(),
        "late enumeration must not publish TrashUpdated after leaving the route"
    );
}

/// Reports `first` rows, waits to be released, then reports `rest` rows.
struct TwoStepTrash {
    first: usize,
    rest: usize,
    release: Mutex<mpsc::Receiver<()>>,
}

impl TrashInventory for TwoStepTrash {
    fn enumerate(
        &self,
        _options: &TrashEnumerateOptions,
        _cancel: &AtomicBool,
        on_batch: &mut dyn FnMut(Vec<TrashInventoryItem>),
    ) -> Result<TrashEnumerationOutcome, TrashError> {
        // Newest first, as the platform reports a large bin.
        let rows = |range: std::ops::Range<usize>| {
            range
                .map(|i| TrashInventoryItem {
                    key: TrashItemKey::from_raw(format!("v1:fake:{i:08}")),
                    native_name: format!("item-{i}").into(),
                    original_path: None,
                    deleted_at_secs: Some(1_800_000_000 - i as i64),
                    raw_deleted_at: None,
                    size_bytes: None,
                    kind: TrashItemKind::File,
                    source_id: "fake".to_owned(),
                    source_label: "Fake".to_owned(),
                })
                .collect()
        };
        on_batch(rows(0..self.first));
        let _ = self
            .release
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(30));
        on_batch(rows(self.first..self.first + self.rest));
        Ok(TrashEnumerationOutcome::Supported {
            sources: Vec::new(),
            cancelled: false,
        })
    }
}

impl Trash for TwoStepTrash {
    fn move_to_trash(&self, _path: &Path) -> Result<TrashMoveOutcome, TrashError> {
        panic!("this test never trashes")
    }

    fn inventory(&self) -> Option<&dyn TrashInventory> {
        Some(self)
    }
}

#[test]
fn a_large_trash_shows_its_newest_rows_while_it_is_still_loading() {
    let vfs = FakeVfs::builder().dir("/home").dir("/right").build();
    let mut ws = fake_vfs_workspace(vfs, "/home", "/right");
    let (release, wait) = mpsc::channel();
    ws.set_trash(Arc::new(TwoStepTrash {
        first: 3_000,
        rest: 2_000,
        release: Mutex::new(wait),
    }));
    ws.open_trash(TrashOpenArgs {
        pane: Some(PaneSide::Left),
    })
    .expect("open trash");
    let tab = TabId::new(ws.column(PaneSide::Left).active().id().get());

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let early = loop {
        let window = query_trash(&mut ws, PaneSide::Left, tab, 0, 5).expect("window");
        if window.total != 0 {
            break window;
        }
        assert!(std::time::Instant::now() < deadline, "no early rows");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(early.loading, "the rest is still being read");
    assert_eq!(early.total, 3_000);
    assert_eq!(early.rows[0].name, "item-0");

    // A partly read Trash must not be emptied as if it were the whole.
    let refused = ws
        .trash_empty_job(TrashEmptyArgs {
            capture: capture_of(&early),
            confirmed: true,
        })
        .expect_err("empty while loading");
    assert!(matches!(
        refused,
        quickthorn_core::CoreError::StaleInventory
    ));

    release.send(()).expect("release");
    assert!(ws
        .wait_trash_ready(
            ws.column(PaneSide::Left).active().id(),
            Duration::from_secs(20)
        )
        .expect("trash tab"));
    let full = query_trash(&mut ws, PaneSide::Left, tab, 0, 5).expect("window");
    assert!(!full.loading);
    assert_eq!(full.total, 5_000);
    assert_eq!(full.rows, early.rows, "the rows on screen do not move");
    assert_ne!(full.generation, early.generation);
}

#[test]
fn sort_filter_twins_orphans_and_source_statuses() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let left_dir = tmp.path().join("left");
    let right_dir = tmp.path().join("right");
    fs::create_dir_all(&left_dir).expect("mkdir");
    fs::create_dir_all(&right_dir).expect("mkdir");

    let built = TrashFixture::builder()
        .source(TrashSourceStatus {
            id: "home".into(),
            label: "Home Trash".into(),
            state: TrashSourceState::Complete,
            detail: None,
            orphan_info_count: 1,
            malformed_count: 2,
        })
        .source(TrashSourceStatus {
            id: "usb".into(),
            label: "USB Mount".into(),
            state: TrashSourceState::TimedOut,
            detail: Some("exceeded 2s deadline".into()),
            orphan_info_count: 0,
            malformed_count: 0,
        })
        .twin_pair(
            "twin1",
            "twin2",
            "report.txt",
            left_dir.join("report.txt"),
            1_700_000_100,
            1_700_000_300,
            b"older".to_vec(),
            b"newer".to_vec(),
        )
        .foreign_file(
            "other_report",
            "report.txt",
            right_dir.join("report.txt"),
            1_700_000_200,
            b"middle-size-payload".to_vec(),
        )
        .orphan_file("orphan", "orphan.bin", b"orphan-data".to_vec())
        .build();

    let (mut ws, engine) =
        local_workspace_with_engine(&left_dir, &right_dir, Arc::clone(&built.trash));
    let registry = build_registry().expect("registry");

    ws.open_trash(TrashOpenArgs {
        pane: Some(PaneSide::Left),
    })
    .expect("open");
    let tab = ws.column(PaneSide::Left).active().id();
    assert!(ws
        .wait_trash_ready(tab, Duration::from_secs(5))
        .expect("ready"));

    let win = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("window");
    assert_eq!(win.total, 4);
    assert_eq!(win.sources.len(), 2);
    assert_eq!(win.sources[0].state, ApiSourceState::Complete);
    assert_eq!(win.sources[0].orphan_info_count, 1);
    assert_eq!(win.sources[0].malformed_count, 2);
    assert_eq!(win.sources[1].state, ApiSourceState::TimedOut);

    // Default sort: DeletedAt desc, unknown last -> twin2 (300), other_report (200), twin1 (100), orphan (None).
    let keys: Vec<&str> = win.rows.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(
        keys,
        vec![
            built.key("twin2").unwrap().as_str(),
            built.key("other_report").unwrap().as_str(),
            built.key("twin1").unwrap().as_str(),
            built.key("orphan").unwrap().as_str(),
        ]
    );
    let orphan_row = &win.rows[3];
    assert!(orphan_row.original_location.is_none());
    assert!(!orphan_row.can_restore_original);

    // Sort by DeletedAt ascending STILL puts unknown last!
    handle_command(
        &mut ws,
        &registry,
        Command::SetTrashSort {
            pane: PaneSide::Left,
            tab,
            sort: TrashSort {
                field: TrashSortField::DeletedAt,
                descending: false,
            },
        },
    )
    .expect("sort asc");
    let win_asc = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("asc");
    assert_eq!(
        win_asc.rows.last().unwrap().key,
        built.key("orphan").unwrap().as_str(),
        "unknown deletion time must remain last even in ascending sort"
    );

    // Filter matches original location (right_dir).
    handle_command(
        &mut ws,
        &registry,
        Command::SetTrashFilter {
            pane: PaneSide::Left,
            tab,
            filter: "right".into(),
        },
    )
    .expect("filter");
    let filtered = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("filtered");
    assert_eq!(filtered.filtered_total, 1);
    assert_eq!(
        filtered.rows[0].key,
        built.key("other_report").unwrap().as_str()
    );

    // Clear filter and select orphan: trash.restore refused, trash.restore_to succeeds!
    handle_command(
        &mut ws,
        &registry,
        Command::SetTrashFilter {
            pane: PaneSide::Left,
            tab,
            filter: String::new(),
        },
    )
    .expect("clear filter");
    handle_command(
        &mut ws,
        &registry,
        Command::SetTrashCursor {
            pane: PaneSide::Left,
            tab,
            key: Some(built.key("orphan").unwrap().as_str().to_owned()),
        },
    )
    .expect("cursor orphan");
    let after_cursor = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("win");
    let cap = capture_of(&after_cursor);

    let err = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "trash.restore".into(),
            args: serde_json::to_value(TrashRestoreArgs {
                capture: cap.clone(),
                conflict_policy: None,
            })
            .expect("json"),
            binding_chord: None,
        },
    )
    .expect_err("restore-to-original must refuse orphan");
    assert_eq!(err.kind, ApiErrorKind::InvalidArguments);

    let res = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "trash.restore_to".into(),
            args: serde_json::to_value(TrashRestoreToArgs {
                capture: cap,
                destination: None,
                conflict_policy: Some(ConflictPolicy::Fail),
            })
            .expect("json"),
            binding_chord: None,
        },
    )
    .expect("restore_to orphan");
    let Some(QueryResult::JobQueued(job_id)) = res else {
        panic!("expected JobQueued");
    };
    assert_eq!(engine.wait(job_id), Some(JobState::Completed));
    assert_eq!(
        fs::read(right_dir.join("orphan.bin")).unwrap(),
        b"orphan-data"
    );
}

#[test]
fn hostile_non_utf8_name_and_lossy_alias_restore_by_key_without_aliasing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let left_dir = tmp.path().join("left");
    let right_dir = tmp.path().join("right");
    fs::create_dir_all(&left_dir).expect("mkdir");
    fs::create_dir_all(&right_dir).expect("mkdir");

    let (invalid_native, literal_lossy) = hostile_lossy_alias_pair();
    let built = TrashFixture::builder()
        .with_hostile_fixtures(&left_dir)
        .build();
    let invalid_key = built
        .key("hostile_non_utf8")
        .expect("invalid key")
        .as_str()
        .to_owned();
    let alias_key = built
        .key("hostile_lossy_alias")
        .expect("alias key")
        .as_str()
        .to_owned();
    assert_ne!(invalid_key, alias_key);

    let (mut ws, engine) =
        local_workspace_with_engine(&left_dir, &right_dir, Arc::clone(&built.trash));
    let registry = build_registry().expect("registry");

    ws.open_trash(TrashOpenArgs {
        pane: Some(PaneSide::Left),
    })
    .expect("open");
    let tab = ws.column(PaneSide::Left).active().id();
    assert!(ws
        .wait_trash_ready(tab, Duration::from_secs(5))
        .expect("ready"));

    let win = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("win");
    let invalid_row = win
        .rows
        .iter()
        .find(|r| r.key == invalid_key)
        .expect("invalid row");
    let alias_row = win
        .rows
        .iter()
        .find(|r| r.key == alias_key)
        .expect("alias row");
    // Both render identically in lossy display text, yet remain distinct rows.
    assert_eq!(invalid_row.name, alias_row.name);

    // Select ONLY the literal U+FFFD alias by its opaque key and restore it:
    // the invalid native item must remain untouched in trash!
    handle_command(
        &mut ws,
        &registry,
        Command::SetTrashCursor {
            pane: PaneSide::Left,
            tab,
            key: Some(alias_key.clone()),
        },
    )
    .expect("select alias by key");
    let win2 = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("win2");
    let Some(QueryResult::JobQueued(job_id)) = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "trash.restore".into(),
            args: serde_json::to_value(TrashRestoreArgs {
                capture: capture_of(&win2),
                conflict_policy: Some(ConflictPolicy::Fail),
            })
            .expect("json"),
            binding_chord: None,
        },
    )
    .expect("restore alias") else {
        panic!("expected JobQueued");
    };
    assert_eq!(engine.wait(job_id), Some(JobState::Completed));
    assert_eq!(
        fs::read(left_dir.join(&literal_lossy)).unwrap(),
        b"literal-fffd-payload"
    );
    assert!(!left_dir.join(&invalid_native).exists());

    // Settled job triggers Trash refresh; invalid native item is still in Trash.
    let _ = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("trigger refresh");
    assert!(ws
        .wait_trash_ready(tab, Duration::from_secs(5))
        .expect("refresh ready"));
    let refreshed = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("refreshed");
    assert!(refreshed.rows.iter().any(|r| r.key == invalid_key));
    assert!(!refreshed.rows.iter().any(|r| r.key == alias_key));
}

#[test]
fn trash_restore_to_refuses_non_local_destination_and_surfaces_cross_volume() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let left_dir = tmp.path().join("left");
    let right_dir = tmp.path().join("right");
    fs::create_dir_all(&left_dir).expect("mkdir");
    fs::create_dir_all(&right_dir).expect("mkdir");

    let built = TrashFixture::builder()
        .item(
            Some("xv"),
            FakeSeedItem::virtual_file("cross.txt", b"xv".to_vec())
                .with_original_path(left_dir.join("cross.txt"))
                .with_deleted_at(1_700_000_100),
            Some(InjectedRestoreFault::CrossVolume {
                reason: "cannot move across filesystems; restore to original location first".into(),
            }),
            None,
        )
        .build();

    // Workspace with FakeVfs (to_os_path -> Unsupported) to prove DestinationNotLocal!
    let vfs = FakeVfs::builder().dir("/local").dir("/remote").build();
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    let mut remote_ws = Workspace::new(table, vp("/local"), vp("/remote")).expect("ws");
    let sink = remote_ws.job_event_sink();
    let remote_engine =
        Arc::new(Engine::new(remote_ws.vfs_provider(), sink).with_trash(built.trash.clone()));
    remote_ws.attach_engine(Arc::clone(&remote_engine));
    let registry = build_registry().expect("registry");

    remote_ws
        .open_trash(TrashOpenArgs {
            pane: Some(PaneSide::Left),
        })
        .expect("open");
    let tab = remote_ws.column(PaneSide::Left).active().id();
    assert!(remote_ws
        .wait_trash_ready(tab, Duration::from_secs(5))
        .expect("ready"));
    let xv_key = built.key("xv").unwrap().as_str().to_owned();
    remote_ws
        .set_trash_cursor(PaneSide::Left, tab, Some(xv_key.clone()))
        .expect("cursor");
    let win = query_trash(&mut remote_ws, PaneSide::Left, tab, 0, 64).expect("win");
    let err = handle_command(
        &mut remote_ws,
        &registry,
        Command::Execute {
            id: "trash.restore_to".into(),
            args: serde_json::to_value(TrashRestoreToArgs {
                capture: capture_of(&win),
                destination: None,
                conflict_policy: None,
            })
            .expect("json"),
            binding_chord: None,
        },
    )
    .expect_err("non-local destination must refuse");
    assert_eq!(err.kind, ApiErrorKind::DestinationNotLocal);
    assert!(
        remote_engine.jobs().is_empty(),
        "must queue nothing on DestinationNotLocal"
    );

    // On a local destination, CrossVolume surfaces typed ItemFailureKind::CrossVolume.
    let (mut local_ws, local_engine) =
        local_workspace_with_engine(&left_dir, &right_dir, Arc::clone(&built.trash));
    local_ws
        .open_trash(TrashOpenArgs {
            pane: Some(PaneSide::Left),
        })
        .expect("open");
    let ltab = local_ws.column(PaneSide::Left).active().id();
    assert!(local_ws
        .wait_trash_ready(ltab, Duration::from_secs(5))
        .expect("ready"));
    local_ws
        .set_trash_cursor(PaneSide::Left, ltab, Some(xv_key))
        .expect("cursor");
    let lwin = query_trash(&mut local_ws, PaneSide::Left, ltab, 0, 64).expect("lwin");
    let Some(QueryResult::JobQueued(job_id)) = handle_command(
        &mut local_ws,
        &registry,
        Command::Execute {
            id: "trash.restore_to".into(),
            args: serde_json::to_value(TrashRestoreToArgs {
                capture: capture_of(&lwin),
                destination: None,
                conflict_policy: Some(ConflictPolicy::Fail),
            })
            .expect("json"),
            binding_chord: None,
        },
    )
    .expect("submit") else {
        panic!("expected JobQueued");
    };
    assert_eq!(
        local_engine.wait(job_id),
        Some(JobState::CompletedWithErrors)
    );
    let keymap = default_keymap().expect("keymap");
    let QueryResult::JobErrors(errs) = handle_query(
        Some(&mut local_ws),
        &registry,
        &keymap,
        Query::JobErrors {
            job: job_id,
            offset: 0,
            len: 16,
        },
    )
    .expect("errors") else {
        panic!("expected JobErrors");
    };
    assert_eq!(errs.errors.len(), 1);
    assert_eq!(errs.errors[0].kind, Some(ItemFailureKind::CrossVolume));
}

#[test]
fn purge_and_empty_always_confirm_ignoring_safety_settings_and_spare_later_arrivals() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let left_dir = tmp.path().join("left");
    let right_dir = tmp.path().join("right");
    fs::create_dir_all(&left_dir).expect("mkdir");
    fs::create_dir_all(&right_dir).expect("mkdir");

    // Explicitly turn BOTH safety confirmation settings OFF!
    let settings_store = SettingsStore::at(tmp.path().join("settings.toml"));
    let mut settings = Settings::default();
    settings.safety.confirm_trash = false;
    settings.safety.confirm_permanent_delete = false;
    settings_store.save(&settings).expect("save settings");

    let built = TrashFixture::builder()
        .foreign_file(
            "one",
            "one.txt",
            left_dir.join("one.txt"),
            1_700_000_100,
            b"1".to_vec(),
        )
        .foreign_file(
            "two",
            "two.txt",
            left_dir.join("two.txt"),
            1_700_000_200,
            b"2".to_vec(),
        )
        .foreign_file(
            "three",
            "three.txt",
            left_dir.join("three.txt"),
            1_700_000_300,
            b"3".to_vec(),
        )
        .build();

    let (mut ws, engine) =
        local_workspace_with_engine(&left_dir, &right_dir, Arc::clone(&built.trash));
    ws.set_settings_store(settings_store);
    let registry = build_registry().expect("registry");

    ws.open_trash(TrashOpenArgs {
        pane: Some(PaneSide::Left),
    })
    .expect("open");
    let tab = ws.column(PaneSide::Left).active().id();
    assert!(ws
        .wait_trash_ready(tab, Duration::from_secs(5))
        .expect("ready"));
    ws.set_trash_cursor(
        PaneSide::Left,
        tab,
        Some(built.key("one").unwrap().as_str().to_owned()),
    )
    .expect("cursor");
    let win = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("win");
    let cap = capture_of(&win);

    // Unconfirmed purge MUST refuse even with both safety settings OFF!
    let purge_err = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "trash.purge".into(),
            args: serde_json::to_value(TrashPurgeArgs {
                capture: cap.clone(),
                confirmed: false,
            })
            .expect("json"),
            binding_chord: None,
        },
    )
    .expect_err("unconfirmed purge must refuse");
    assert_eq!(purge_err.kind, ApiErrorKind::ConfirmationRequired);
    assert!(purge_err.reason.to_lowercase().contains("permanently"));
    assert!(purge_err.reason.contains("one.txt"));
    assert!(engine.jobs().is_empty());

    // Unconfirmed empty MUST refuse with count and "permanently".
    let empty_err = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "trash.empty".into(),
            args: serde_json::to_value(TrashEmptyArgs {
                capture: cap.clone(),
                confirmed: false,
            })
            .expect("json"),
            binding_chord: None,
        },
    )
    .expect_err("unconfirmed empty must refuse");
    assert_eq!(empty_err.kind, ApiErrorKind::ConfirmationRequired);
    assert!(empty_err.reason.to_lowercase().contains("permanently"));
    assert!(empty_err.reason.contains("3 items"));

    // Stale capture must refuse with StaleInventory.
    let stale_err = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "trash.empty".into(),
            args: serde_json::to_value(TrashEmptyArgs {
                capture: TrashCapture {
                    inventory_generation: cap.inventory_generation + 99,
                    ..cap.clone()
                },
                confirmed: true,
            })
            .expect("json"),
            binding_chord: None,
        },
    )
    .expect_err("stale capture must refuse");
    assert_eq!(stale_err.kind, ApiErrorKind::StaleInventory);

    // Seed a 4th item AFTER the capture's inventory generation was enumerated!
    let fourth_key = built.trash.seed_item(
        FakeSeedItem::virtual_file("fourth.txt", b"4".to_vec())
            .with_original_path(left_dir.join("fourth.txt"))
            .with_deleted_at(1_700_000_999),
    );

    // Confirmed empty against the 3-item generation deletes the 3 and SPARES the 4th!
    let Some(QueryResult::JobQueued(job_id)) = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "trash.empty".into(),
            args: serde_json::to_value(TrashEmptyArgs {
                capture: cap,
                confirmed: true,
            })
            .expect("json"),
            binding_chord: None,
        },
    )
    .expect("confirmed empty") else {
        panic!("expected JobQueued");
    };
    assert_eq!(engine.wait(job_id), Some(JobState::Completed));

    // Refresh Trash and confirm ONLY fourth.txt remains.
    let _ = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("trigger refresh");
    assert!(ws
        .wait_trash_ready(tab, Duration::from_secs(5))
        .expect("ready"));
    let remaining = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("remaining");
    assert_eq!(remaining.total, 1);
    assert_eq!(remaining.rows[0].key, fourth_key.as_str());
    assert_eq!(remaining.rows[0].name, "fourth.txt");
}

#[test]
fn delete_chords_and_route_dispatch_never_make_f8_permanent() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let left_dir = tmp.path().join("left");
    let right_dir = tmp.path().join("right");
    fs::create_dir_all(&left_dir).expect("mkdir");
    fs::create_dir_all(&right_dir).expect("mkdir");

    let built = TrashFixture::builder()
        .foreign_file(
            "item",
            "doc.txt",
            left_dir.join("doc.txt"),
            1_700_000_100,
            b"doc".to_vec(),
        )
        .build();
    let (mut ws, engine) =
        local_workspace_with_engine(&left_dir, &right_dir, Arc::clone(&built.trash));
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");

    ws.open_trash(TrashOpenArgs {
        pane: Some(PaneSide::Left),
    })
    .expect("open");
    let tab = ws.column(PaneSide::Left).active().id();
    assert!(ws
        .wait_trash_ready(tab, Duration::from_secs(5))
        .expect("ready"));
    ws.set_trash_cursor(
        PaneSide::Left,
        tab,
        Some(built.key("item").unwrap().as_str().to_owned()),
    )
    .expect("cursor");

    // F8 -> file.trash dispatches trash.purge under confirmation rule (same as Shift+Delete / Shift+F8).
    let f8_err = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "file.trash".into(),
            args: json!({}),
            binding_chord: Some("F8".into()),
        },
    )
    .expect_err("unconfirmed F8 in Trash must ask before purging");
    assert_eq!(f8_err.kind, ApiErrorKind::ConfirmationRequired);
    assert!(f8_err.reason.contains("doc.txt"));
    assert!(f8_err.reason.to_lowercase().contains("permanently"));
    assert!(engine.jobs().is_empty());

    // Shift+Delete -> file.delete_permanent dispatches trash.purge under confirmation rule.
    let shift_del_err = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "file.delete_permanent".into(),
            args: json!({}),
            binding_chord: Some("Shift+Delete".into()),
        },
    )
    .expect_err("unconfirmed Shift+Delete must ask");
    assert_eq!(shift_del_err.kind, ApiErrorKind::ConfirmationRequired);
    assert!(shift_del_err.reason.contains("doc.txt"));
    assert!(shift_del_err.reason.to_lowercase().contains("permanently"));

    // Other file-only commands and file queries return NotFileRoute.
    let copy_err = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "file.copy".into(),
            args: json!(null),
            binding_chord: None,
        },
    )
    .expect_err("file.copy on Trash must return NotFileRoute");
    assert_eq!(copy_err.kind, ApiErrorKind::NotFileRoute);
    let list_err = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::ListWindow {
            tab,
            offset: 0,
            len: 64,
        },
    )
    .expect_err("ListWindow on Trash must return NotFileRoute");
    assert_eq!(list_err.kind, ApiErrorKind::NotFileRoute);

    // F6 -> file.move dispatches trash.restore_to targeting the opposite pane!
    let Some(QueryResult::JobQueued(move_job)) = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "file.move".into(),
            args: json!(null),
            binding_chord: Some("F6".into()),
        },
    )
    .expect("F6 in Trash restores to opposite pane") else {
        panic!("expected JobQueued");
    };
    assert_eq!(engine.wait(move_job), Some(JobState::Completed));
    assert_eq!(fs::read(right_dir.join("doc.txt")).unwrap(), b"doc");
}

#[test]
fn session_capture_omits_trash_and_restart_restores_file_route_with_zero_trash_io() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let docs = tmp.path().join("docs");
    let right = tmp.path().join("right");
    fs::create_dir_all(&docs).expect("mkdir");
    fs::create_dir_all(&right).expect("mkdir");
    let session_path = tmp.path().join("session.toml");

    let trash1 = Arc::new(FakeTrash::new());
    let mut ws = Workspace::new(
        MountTable::platform_local(),
        local_vpath(&docs),
        local_vpath(&right),
    )
    .expect("ws");
    ws.set_trash(trash1.clone());
    ws.set_session_store(SessionStore::at(&session_path));

    ws.open_trash(TrashOpenArgs {
        pane: Some(PaneSide::Left),
    })
    .expect("open trash");
    let tab = ws.column(PaneSide::Left).active().id();
    assert!(ws
        .wait_trash_ready(tab, Duration::from_secs(5))
        .expect("ready"));
    ws.flush_session().expect("flush");
    drop(ws);

    let raw_toml = fs::read_to_string(&session_path).expect("read session.toml");
    assert!(
        !raw_toml.contains("kind = \"trash\""),
        "session.toml must never persist a Trash route:\n{raw_toml}"
    );

    // Reopen fresh workspace from session.toml with a fresh instrumented FakeTrash.
    let trash2 = Arc::new(FakeTrash::new());
    let mut restored = Workspace::new(
        MountTable::platform_local(),
        local_vpath(&right),
        local_vpath(&right),
    )
    .expect("ws2");
    restored.set_trash(trash2.clone());
    restored
        .restore_session_with_auto_reconnect(
            SessionStore::at(&session_path),
            local_vpath(&right),
            None,
        )
        .expect("restore");

    assert_eq!(
        restored.column(PaneSide::Left).active().route(),
        PaneRoute::file(local_vpath(&docs).display())
    );
    assert_eq!(
        trash2.inventory_read_count(),
        0,
        "reopening Quickthorn must not enumerate Trash"
    );
}

#[test]
fn unsupported_platform_shows_reason_refuses_actions_and_opens_os_trash() {
    let vfs = FakeVfs::builder().dir("/a").dir("/b").build();
    let mut ws = fake_vfs_workspace(vfs, "/a", "/b");
    let built = TrashFixture::builder()
        .unsupported("Listing and restoring Trash on macOS require Finder")
        .build();
    ws.set_trash(built.trash.clone());
    let opener = Arc::new(FakeOpener::new());
    ws.set_system_opener(Arc::clone(&opener) as Arc<dyn quickthorn_platform::opener::SystemOpener>);
    let registry = build_registry().expect("registry");

    ws.open_trash(TrashOpenArgs {
        pane: Some(PaneSide::Left),
    })
    .expect("open trash");
    let tab = ws.column(PaneSide::Left).active().id();
    assert!(ws
        .wait_trash_ready(tab, Duration::from_secs(5))
        .expect("ready"));

    let win = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("win");
    assert!(win.rows.is_empty());
    match &win.support {
        TrashPlatformSupport::Unsupported {
            reason,
            can_open_os_trash,
        } => {
            assert!(reason.contains("Finder"));
            assert!(*can_open_os_trash);
        }
        TrashPlatformSupport::Supported => panic!("expected Unsupported"),
    }

    let err = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "trash.restore".into(),
            args: serde_json::to_value(TrashRestoreArgs {
                capture: capture_of(&win),
                conflict_policy: None,
            })
            .expect("json"),
            binding_chord: None,
        },
    )
    .expect_err("unsupported restore must refuse");
    assert!(matches!(err.kind, ApiErrorKind::Unsupported { .. }));

    // Open OS trash invokes SystemOpener without enumerating trash again.
    let reads_before = built.trash.inventory_read_count();
    handle_command(&mut ws, &registry, Command::OpenOsTrash).expect("open os trash");
    assert_eq!(built.trash.inventory_read_count(), reads_before);
    assert!(
        !opener.opened().is_empty() || !opener.opened_urls().is_empty(),
        "OpenOsTrash must invoke SystemOpener"
    );
}

#[test]
fn trash_commands_are_registered_discoverable_and_default_keymap_unchanged() {
    let registry = build_registry().expect("registry");
    let catalog = phase2a_commands();
    let trash_ids = [
        "trash.open",
        "trash.restore",
        "trash.restore_to",
        "trash.purge",
        "trash.empty",
    ];
    for id in trash_ids {
        let meta = catalog
            .iter()
            .find(|m| m.id.as_str() == id)
            .unwrap_or_else(|| panic!("missing command `{id}`"));
        assert!(
            meta.default_binding.is_none(),
            "command `{id}` must have no default key binding"
        );
        if matches!(id, "trash.purge" | "trash.empty") {
            assert!(
                meta.title.to_lowercase().contains("permanently"),
                "title for `{id}` must say permanently, got `{}`",
                meta.title
            );
        }
        if id == "trash.restore" {
            assert!(
                !meta.title.to_lowercase().contains("overwrite"),
                "title for trash.restore must not imply overwriting, got `{}`",
                meta.title
            );
        }
    }

    // Discoverable in registry search for "trash".
    let matches: Vec<&str> = registry
        .fuzzy_match("trash")
        .into_iter()
        .map(|m| m.id.as_str())
        .collect();
    for id in trash_ids {
        assert!(
            matches.contains(&id),
            "fuzzy_match(\"trash\") must offer `{id}`"
        );
    }

    // Default keymap has zero trash.* bindings and F8 still binds file.trash.
    let keymap = default_keymap().expect("keymap");
    let bindings: Vec<_> = keymap.bindings().collect();
    assert!(
        !bindings
            .iter()
            .any(|(_, b)| b.command.as_str().starts_with("trash.")),
        "default keymap must not bind any trash.* commands"
    );
    let (_, f8) = bindings
        .iter()
        .find(|(chords, _)| chords.len() == 1 && chords[0].to_string() == "F8")
        .expect("F8 binding");
    assert_eq!(f8.command.as_str(), "file.trash");
}

#[test]
fn unsupported_refresh_clears_cached_text_and_filter_does_not_panic() {
    let built = TrashFixture::builder()
        .foreign_file(
            "a",
            "alpha.txt",
            "/tmp/alpha.txt",
            1_700_000_100,
            b"a".to_vec(),
        )
        .foreign_file(
            "b",
            "beta.txt",
            "/tmp/beta.txt",
            1_700_000_200,
            b"b".to_vec(),
        )
        .build();
    let vfs = FakeVfs::builder().dir("/work").build();
    let mut ws = fake_vfs_workspace(vfs, "/work", "/work");
    ws.set_trash(built.trash.clone());
    let timeout = Duration::from_secs(5);

    ws.open_trash(TrashOpenArgs {
        pane: Some(PaneSide::Left),
    })
    .expect("open trash");
    let tab = ws.column(PaneSide::Left).active().id();
    assert!(ws.wait_trash_ready(tab, timeout).expect("wait"));
    let win1 = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("win1");
    assert_eq!(win1.total, 2);

    // Flip the workspace's trash backend to unsupported and refresh.
    ws.set_trash(Arc::new(FakeTrash::unsupported(
        "unsupported after refresh",
    )));
    ws.refresh_trash_tab(PaneSide::Left, tab).expect("refresh");
    assert!(ws.wait_trash_ready(tab, timeout).expect("wait unsupported"));

    // Filtering via both SetTrashFilter and custom query override must stay empty and never panic.
    ws.set_trash_filter(PaneSide::Left, tab, "alpha".into())
        .expect("set_trash_filter");
    let win2 = query_trash(&mut ws, PaneSide::Left, tab, 0, 64).expect("win2");
    assert_eq!(win2.total, 0);
    assert_eq!(win2.filtered_total, 0);
    assert!(win2.rows.is_empty());

    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let win3 = match handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::TrashWindow {
            pane: PaneSide::Left,
            tab,
            offset: 0,
            len: 64,
            sort: None,
            filter: Some("beta".into()),
        },
    )
    .expect("custom filter query")
    {
        QueryResult::TrashWindow(w) => w,
        other => panic!("unexpected query result: {other:?}"),
    };
    assert_eq!(win3.total, 0);
    assert_eq!(win3.filtered_total, 0);
    assert!(win3.rows.is_empty());
}
