//! favorite-places task 4.2: the place commands in the registry.
//!
//! `hotlist.add { both_panes }` captures both panes' active tabs through the
//! shared dispatch and saves a pair; availability explains why Add both panes,
//! Open group as tabs and Undo open cannot run; the commands are discoverable
//! by the words users search for; and no default chord moves (Ctrl+Z stays file
//! Undo, Ctrl+D stays the favorites picker).
//!
//! Assertions read the favorite store file, tab strips and registry data, not
//! printed text.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiErrorKind, Command, FavoriteMutation, FavoritePlace, FavoriteRecord, FavoriteTarget,
    PaneSide, PlaceCommandState, PlaceUnavailable, Query, QueryResult,
};
use quickthorn_core::{
    build_registry, default_keymap, default_keymap_with_terminal, favorite_local_target,
    handle_command, handle_query, FavoriteStore, Keymap, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath, VfsProvider};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(15);

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}

fn local(value: &str) -> FavoriteTarget {
    favorite_local_target(&path(value))
}

struct Fixture {
    ws: Workspace,
    store: FavoriteStore,
    _dir: tempfile::TempDir,
}

/// Two panes over a local tree. Each pane's active tab is deliberately not its
/// first: `/l-other` and `/r-other` are the inactive first tabs.
fn fixture() -> Fixture {
    let mut builder = FakeVfs::builder();
    for dir in ["/l-other", "/l-active", "/r-other", "/r-active"] {
        builder = builder.dir(dir).file(&format!("{dir}/f.txt"), 1);
    }
    let vfs = Arc::new(builder.build().with_kind(ProviderKind::Local));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs as Arc<dyn VfsProvider + Send + Sync>);
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut ws = Workspace::new(mounts, path("/l-other"), path("/r-other")).expect("workspace");
    ws.attach_hotlist_store(store.clone()).expect("store");
    for (side, active) in [
        (PaneSide::Left, "/l-active"),
        (PaneSide::Right, "/r-active"),
    ] {
        ws.new_tab(side).expect("second tab");
        ws.navigate(side, path(active)).expect("navigate");
        wait_listing(&ws, side);
    }
    Fixture {
        ws,
        store,
        _dir: dir,
    }
}

fn wait_listing(ws: &Workspace, side: PaneSide) {
    let session = ws.column(side).active().file().expect("file tab").session();
    let deadline = Instant::now() + WAIT;
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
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

fn revision(fx: &Fixture) -> String {
    fx.store.load().expect("load").revision()
}

fn records(fx: &Fixture) -> Vec<FavoriteRecord> {
    fx.store.load().expect("load").entries().to_vec()
}

fn assert_field_error(error: quickthorn_api::ApiError, field: &str) {
    assert_eq!(
        error.kind,
        ApiErrorKind::FavoriteValidation {
            field: field.into()
        },
        "{error:?}"
    );
}

/// The pair record's targets in left, right order.
fn pair_sides(record: &FavoriteRecord) -> (FavoriteTarget, FavoriteTarget) {
    match &record.place {
        FavoritePlace::Pair { left, right } => (left.target.clone(), right.target.clone()),
        other => panic!("expected a pair, got {other:?}"),
    }
}

/// Add both panes saves one pair: the left pane's active folder on the left,
/// the right pane's on the right, whichever pane invoked it, with no preset.
#[test]
fn add_both_panes_saves_a_pair_of_the_two_active_folders() {
    for invoking in [PaneSide::Left, PaneSide::Right] {
        let mut fx = fixture();
        fx.ws.set_active_side(invoking);
        let context = fx.ws.capture_folder_context(None);
        let read = revision(&fx);
        let result = execute(
            &mut fx.ws,
            "hotlist.add",
            json!({"both_panes": context, "expected_revision": read}),
        )
        .expect("a pair is added");
        let Some(QueryResult::FavoriteMutation(result)) = result else {
            panic!("expected a favorite mutation, got {result:?}");
        };
        let saved = records(&fx);
        assert_eq!(saved.len(), 1, "exactly one record is added");
        let record = &saved[0];
        assert_eq!(result.record_id.as_deref(), Some(record.id.as_str()));
        assert_eq!(
            pair_sides(record),
            (local("/l-active"), local("/r-active")),
            "left is the left pane's folder whichever pane invoked it"
        );
        assert!(
            record.place.targets().all(|place| place.view.is_none()),
            "capture saves no preset"
        );
    }
}

/// Like Add with a pair or preset, Add both panes carries the revision its
/// editor read; omitting it saves nothing.
#[test]
fn add_both_panes_requires_the_revision_the_editor_read() {
    let mut fx = fixture();
    let context = fx.ws.capture_folder_context(None);
    let before = std::fs::read(fx.store.path()).ok();
    let error = execute(&mut fx.ws, "hotlist.add", json!({"both_panes": context}))
        .expect_err("revision required");
    assert_field_error(error, "expected_revision");
    assert_eq!(std::fs::read(fx.store.path()).ok(), before);
}

/// A capture whose tab moved on is stale; nothing is saved.
#[test]
fn add_both_panes_with_a_stale_capture_saves_nothing() {
    let mut fx = fixture();
    let context = fx.ws.capture_folder_context(None);
    let read = revision(&fx);
    fx.ws
        .navigate(PaneSide::Right, path("/r-other"))
        .expect("navigate");
    let error = execute(
        &mut fx.ws,
        "hotlist.add",
        json!({"both_panes": context, "expected_revision": read}),
    )
    .expect_err("stale capture");
    assert_eq!(error.kind, ApiErrorKind::FolderTargetStale, "{error:?}");
    assert!(records(&fx).is_empty());
}

/// Both-panes is one more capture form: combined with another it is refused,
/// naming the field, before anything is read.
#[test]
fn add_both_panes_is_exclusive_with_the_other_capture_forms() {
    let mut fx = fixture();
    let context = fx.ws.capture_folder_context(None);
    let read = revision(&fx);
    let record = FavoriteRecord::folder("", "Elsewhere", local("/l-other"));
    for (extra, value) in [
        (
            "source",
            serde_json::to_value(&context.source).expect("json"),
        ),
        ("record", serde_json::to_value(&record).expect("json")),
    ] {
        let mut args = json!({"both_panes": context, "expected_revision": read});
        args[extra] = value;
        let error = execute(&mut fx.ws, "hotlist.add", args).expect_err(extra);
        assert_field_error(error, "source");
    }
    assert!(records(&fx).is_empty());
}

/// A pane on a catalogue route has no durable folder target. Execution names
/// that pane and saves nothing; the file stays byte-identical.
#[test]
fn add_both_panes_refuses_a_catalogue_pane_by_name() {
    for catalogue in [PaneSide::Left, PaneSide::Right] {
        let mut fx = fixture();
        // Seed the store so "nothing saved" compares real bytes.
        fx.store
            .mutate(
                None,
                FavoriteMutation::Add {
                    record: FavoriteRecord::folder("", "Seed", local("/l-other")),
                },
            )
            .expect("seed");
        execute(&mut fx.ws, "hotlist.refresh", Value::Null).expect("refresh");
        execute(
            &mut fx.ws,
            "locations.browse_network",
            json!({"pane": catalogue}),
        )
        .expect("catalogue route");
        let context = fx.ws.capture_folder_context(None);
        let read = revision(&fx);
        let before = std::fs::read(fx.store.path()).expect("file");
        let error = execute(
            &mut fx.ws,
            "hotlist.add",
            json!({"both_panes": context, "expected_revision": read}),
        )
        .expect_err("catalogue pane refused");
        let field = match catalogue {
            PaneSide::Left => "left",
            PaneSide::Right => "right",
        };
        assert_field_error(error, field);
        assert_eq!(std::fs::read(fx.store.path()).expect("file"), before);
    }
}

fn keymaps() -> [(&'static str, Keymap); 2] {
    [
        ("desktop", default_keymap().expect("desktop keymap")),
        (
            "terminal",
            default_keymap_with_terminal().expect("terminal keymap"),
        ),
    ]
}

/// The commands a default chord sequence runs in `keymap`.
fn bound_commands(keymap: &Keymap, chord: &str) -> Vec<String> {
    keymap
        .bindings()
        .filter(|(sequence, _)| {
            sequence
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
                == chord
        })
        .map(|(_, binding)| binding.command.clone())
        .collect()
}

/// Ctrl+Z stays global file Undo and Ctrl+D the favorites picker; no place
/// command gained a default chord in either layer.
#[test]
fn place_commands_reserve_no_chord_and_leave_ctrl_z_and_ctrl_d_alone() {
    for (name, keymap) in keymaps() {
        assert_eq!(
            bound_commands(&keymap, "Ctrl+Z"),
            ["file.undo"],
            "{name}: Ctrl+Z is file Undo"
        );
        assert_eq!(
            bound_commands(&keymap, "Ctrl+D"),
            ["hotlist.go"],
            "{name}: Ctrl+D is the favorites picker"
        );
        for (_, binding) in keymap.bindings() {
            assert!(
                !matches!(
                    binding.command.as_str(),
                    "hotlist.add" | "hotlist.open_group" | "hotlist.undo_open"
                ),
                "{name}: {} must have no default chord",
                binding.command
            );
        }
    }
}

fn commands_matching(query: &str) -> Vec<String> {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    match handle_query(
        None,
        &registry,
        &keymap,
        Query::Commands {
            query: Some(query.into()),
        },
    )
    .expect("commands")
    {
        QueryResult::Commands(commands) => commands.into_iter().map(|info| info.id).collect(),
        other => panic!("expected commands, got {other:?}"),
    }
}

/// Each place action names the words users search for in its own title or
/// description, and command search finds it by them.
#[test]
fn place_commands_are_discoverable_by_the_words_users_search_for() {
    let registry = build_registry().expect("registry");
    let text = |id: &str| {
        let meta = registry
            .enumerate()
            .into_iter()
            .find(|meta| meta.id.as_str() == id)
            .unwrap_or_else(|| panic!("{id} is not registered"));
        format!("{} {}", meta.title, meta.description.unwrap_or("")).to_lowercase()
    };
    let expected: [(&str, &[&str]); 4] = [
        ("hotlist.add", &["favorites", "pair", "both panes"]),
        (
            "hotlist.go",
            &["bookmarks", "hotlist", "pair", "both panes"],
        ),
        (
            "hotlist.open_group",
            &["favorite", "bookmarks", "hotlist", "tabs"],
        ),
        (
            "hotlist.undo_open",
            &["favorite", "pair", "group", "both panes", "tabs"],
        ),
    ];
    for (id, words) in expected {
        let described = text(id);
        for word in words {
            assert!(
                described.contains(word),
                "{id} must mention `{word}`, got `{described}`"
            );
        }
    }
    for (query, id) in [
        ("add both panes", "hotlist.add"),
        ("favorite pair", "hotlist.go"),
        ("group as tabs", "hotlist.open_group"),
        ("undo open", "hotlist.undo_open"),
    ] {
        assert!(
            commands_matching(query).iter().any(|found| found == id),
            "searching `{query}` must find {id}"
        );
    }
}

fn availability(ws: &mut Workspace, group_id: Option<&str>) -> quickthorn_api::PlaceAvailability {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    match handle_query(
        Some(ws),
        &registry,
        &keymap,
        Query::PlaceAvailability {
            group_id: group_id.map(str::to_owned),
        },
    )
    .expect("availability")
    {
        QueryResult::PlaceAvailability(answer) => answer,
        other => panic!("expected availability, got {other:?}"),
    }
}

fn unavailable(reasons: Vec<PlaceUnavailable>) -> PlaceCommandState {
    PlaceCommandState::Unavailable { reasons }
}

fn mutate(fx: &mut Fixture, mutation: FavoriteMutation) -> quickthorn_api::FavoriteMutationResult {
    let result = fx
        .store
        .mutate(Some(&revision(fx)), mutation)
        .expect("mutation")
        .1;
    execute(&mut fx.ws, "hotlist.refresh", Value::Null).expect("refresh");
    result
}

fn group_id(fx: &Fixture, name: &str) -> String {
    fx.store
        .load()
        .expect("load")
        .groups()
        .iter()
        .find(|group| group.name == name)
        .expect("group")
        .id
        .clone()
}

/// Add both panes is available on two folder routes, and names each pane that
/// shows a catalogue; availability and execution agree.
#[test]
fn add_both_panes_availability_names_every_non_durable_pane() {
    let mut fx = fixture();
    assert_eq!(
        availability(&mut fx.ws, None).add_both_panes,
        PlaceCommandState::Available
    );
    for (catalogue, expected) in [
        (vec![PaneSide::Right], vec![PaneSide::Right]),
        (
            vec![PaneSide::Left, PaneSide::Right],
            vec![PaneSide::Left, PaneSide::Right],
        ),
    ] {
        let mut fx = fixture();
        for pane in &catalogue {
            execute(
                &mut fx.ws,
                "locations.browse_network",
                json!({"pane": pane}),
            )
            .expect("catalogue route");
        }
        assert_eq!(
            availability(&mut fx.ws, None).add_both_panes,
            unavailable(
                expected
                    .into_iter()
                    .map(|pane| PlaceUnavailable::PaneNotDurable { pane })
                    .collect()
            )
        );
        let context = fx.ws.capture_folder_context(None);
        let read = revision(&fx);
        execute(
            &mut fx.ws,
            "hotlist.add",
            json!({"both_panes": context, "expected_revision": read}),
        )
        .expect_err("execution agrees with availability");
        assert!(records(&fx).is_empty(), "execution saved nothing");
    }
}

/// Open group is unavailable for an unknown group and for a group with no
/// single-folder favorite (empty, or only pairs); available otherwise. The
/// execution refusals match.
#[test]
fn open_group_availability_distinguishes_unknown_empty_and_openable() {
    let mut fx = fixture();
    assert_eq!(availability(&mut fx.ws, None).open_group, None);
    for name in ["Empty", "Pairs", "Folders"] {
        mutate(
            &mut fx,
            FavoriteMutation::SaveGroup {
                group: quickthorn_api::FavoriteGroup {
                    id: String::new(),
                    name: name.into(),
                },
            },
        );
    }
    let (empty, pairs, folders) = (
        group_id(&fx, "Empty"),
        group_id(&fx, "Pairs"),
        group_id(&fx, "Folders"),
    );
    mutate(
        &mut fx,
        FavoriteMutation::Add {
            record: FavoriteRecord {
                group_id: Some(pairs.clone()),
                place: FavoritePlace::Pair {
                    left: local("/l-other").into(),
                    right: local("/r-other").into(),
                },
                ..FavoriteRecord::folder("", "Pair", local("/l-other"))
            },
        },
    );
    mutate(
        &mut fx,
        FavoriteMutation::Add {
            record: FavoriteRecord {
                group_id: Some(folders.clone()),
                ..FavoriteRecord::folder("", "Folder", local("/l-other"))
            },
        },
    );
    let state = |fx: &mut Fixture, id: &str| availability(&mut fx.ws, Some(id)).open_group;
    assert_eq!(state(&mut fx, &folders), Some(PlaceCommandState::Available));
    for (id, reason) in [
        (
            empty.clone(),
            PlaceUnavailable::GroupEmpty {
                group_id: empty.clone(),
            },
        ),
        (
            pairs.clone(),
            PlaceUnavailable::GroupEmpty {
                group_id: pairs.clone(),
            },
        ),
        (
            "no-such-group".to_owned(),
            PlaceUnavailable::UnknownGroup {
                group_id: "no-such-group".into(),
            },
        ),
    ] {
        assert_eq!(state(&mut fx, &id), Some(unavailable(vec![reason])), "{id}");
    }
    let tabs = |fx: &Fixture| fx.ws.column(PaneSide::Left).tabs().len();
    let before = tabs(&fx);
    for (id, kind) in [
        (empty, ApiErrorKind::GroupEmpty),
        (pairs, ApiErrorKind::GroupEmpty),
        ("no-such-group".to_owned(), ApiErrorKind::FavoriteNotFound),
    ] {
        let error = execute(&mut fx.ws, "hotlist.open_group", json!({"group_id": id}))
            .expect_err("unavailable group refuses");
        assert_eq!(error.kind, kind, "{id}");
    }
    assert_eq!(tabs(&fx), before, "refusals open nothing");
}

/// Undo open is unavailable until a pair or group activation leaves a receipt,
/// and again once it is consumed.
#[test]
fn undo_open_availability_follows_the_receipt() {
    let mut fx = fixture();
    assert_eq!(
        availability(&mut fx.ws, None).undo_open,
        unavailable(vec![PlaceUnavailable::NoReceipt])
    );
    let pair = mutate(
        &mut fx,
        FavoriteMutation::Add {
            record: FavoriteRecord {
                place: FavoritePlace::Pair {
                    left: local("/l-other").into(),
                    right: local("/r-other").into(),
                },
                ..FavoriteRecord::folder("", "Pair", local("/l-other"))
            },
        },
    )
    .record_id
    .expect("pair id");
    execute(&mut fx.ws, "hotlist.go", json!({"id": pair})).expect("pair opens");
    assert!(fx.ws.place_open_receipt().is_some());
    assert_eq!(
        availability(&mut fx.ws, None).undo_open,
        PlaceCommandState::Available
    );
    execute(&mut fx.ws, "hotlist.undo_open", Value::Null).expect("undo");
    assert_eq!(
        availability(&mut fx.ws, None).undo_open,
        unavailable(vec![PlaceUnavailable::NoReceipt])
    );
    let error =
        execute(&mut fx.ws, "hotlist.undo_open", Value::Null).expect_err("nothing left to undo");
    assert_eq!(error.kind, ApiErrorKind::NothingToUndoOpen);
}

const HOST: &str = "nas.example";
const SHARE: &str = "Team";

struct Drives(Vec<quickthorn_platform::drives::DriveEntry>);
impl quickthorn_platform::drives::DriveProbe for Drives {
    fn probe(&self) -> quickthorn_platform::drives::DriveSnapshot {
        quickthorn_platform::drives::DriveSnapshot {
            entries: self.0.clone(),
            errors: vec![],
        }
    }
}

/// The left pane shows a mounted SMB share's `deep` folder, the right pane a
/// local folder. `saved` controls whether the share has a saved connection.
fn remote_fixture(saved: bool) -> (Fixture, String) {
    use quickthorn_platform::drives::{
        DriveAccess, DriveCache, DriveEntry, SmbIdentity, VolumeKind,
    };
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/home")
            .dir("/mnt")
            .dir("/mnt/team")
            .dir("/mnt/team/deep")
            .file("/mnt/team/deep/f.txt", 1)
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs as Arc<dyn VfsProvider + Send + Sync>);
    let share = DriveEntry {
        root: "/mnt/team".into(),
        label: format!("{SHARE} on {HOST}"),
        kind: VolumeKind::Network,
        media: quickthorn_platform::drives::MediaKind::Unknown,
        access: DriveAccess::Reachable,
        total_bytes: None,
        available_bytes: None,
        smb_identity: SmbIdentity::new(HOST, SHARE),
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let mut ws = Workspace::new_with_drives_and_settings(
        mounts,
        path("/mnt/team/deep"),
        path("/home"),
        DriveCache::new(Box::new(Drives(vec![share]))),
        None,
    )
    .expect("workspace");
    ws.list_locations(true);
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    ws.attach_hotlist_store(store.clone()).expect("store");
    let connections = quickthorn_core::ConnectionStore::at(dir.path().join("connections.toml"));
    let id = if saved {
        connections
            .create(quickthorn_core::SavedConnection {
                id: String::new(),
                nickname: "Team share".into(),
                kind: quickthorn_core::ConnectionKind::Smb,
                host: HOST.into(),
                port: 445,
                username: String::new(),
                remote_root: None,
                share: Some(SHARE.into()),
                auto_reconnect: false,
                auth: Default::default(),
            })
            .expect("saved connection")
            .id
    } else {
        String::new()
    };
    ws.set_connection_store(connections);
    for side in [PaneSide::Left, PaneSide::Right] {
        wait_listing(&ws, side);
    }
    (
        Fixture {
            ws,
            store,
            _dir: dir,
        },
        id,
    )
}

/// A remote pane saves a saved-connection target, never its mount path; the
/// local side stays a local target.
#[test]
fn add_both_panes_saves_a_remote_side_as_a_saved_connection_target() {
    let (mut fx, connection) = remote_fixture(true);
    let context = fx.ws.capture_folder_context(None);
    let read = revision(&fx);
    execute(
        &mut fx.ws,
        "hotlist.add",
        json!({"both_panes": context, "expected_revision": read}),
    )
    .expect("a mixed pair is added");
    let saved = records(&fx);
    assert_eq!(saved.len(), 1);
    assert_eq!(
        pair_sides(&saved[0]),
        (
            FavoriteTarget::SavedConnection {
                connection_id: connection,
                relative_path: "deep".into(),
            },
            local("/home")
        )
    );
}

/// A remote pane without exactly one saved connection is not durable: the
/// command is unavailable naming that pane, execution saves nothing.
#[test]
fn add_both_panes_refuses_a_remote_pane_without_a_saved_connection() {
    let (mut fx, _) = remote_fixture(false);
    assert_eq!(
        availability(&mut fx.ws, None).add_both_panes,
        unavailable(vec![PlaceUnavailable::PaneNotDurable {
            pane: PaneSide::Left
        }])
    );
    let context = fx.ws.capture_folder_context(None);
    let read = revision(&fx);
    let error = execute(
        &mut fx.ws,
        "hotlist.add",
        json!({"both_panes": context, "expected_revision": read}),
    )
    .expect_err("remote pane without a saved connection");
    assert_field_error(error, "left");
    assert!(records(&fx).is_empty());
}

/// Two panes on folders with the given names.
fn named_fixture(left: &str, right: &str) -> Fixture {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir(&format!("/{left}"))
            .dir(&format!("/{right}"))
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs as Arc<dyn VfsProvider + Send + Sync>);
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut ws = Workspace::new(
        mounts,
        path(&format!("/{left}")),
        path(&format!("/{right}")),
    )
    .expect("workspace");
    ws.attach_hotlist_store(store.clone()).expect("store");
    for side in [PaneSide::Left, PaneSide::Right] {
        wait_listing(&ws, side);
    }
    Fixture {
        ws,
        store,
        _dir: dir,
    }
}

/// The generated pair label is always a valid favorite name: at most 256
/// UTF-8 bytes, cut on a character boundary, with both targets exact. Long
/// ASCII, multibyte and uneven names all save; short names stay whole.
#[test]
fn add_both_panes_labels_stay_within_the_name_limit() {
    let limit = quickthorn_core::MAX_FAVORITE_NAME_BYTES;
    let ascii = |c: char| c.to_string().repeat(127);
    let cjk = |c: char| c.to_string().repeat(255 / c.len_utf8());
    let cases = [
        (ascii('a'), ascii('b')),
        ("\u{4e00}".repeat(85), "\u{4e8c}".repeat(85)),
        (cjk('\u{1f600}'), "\u{1f680}".repeat(63)),
        ("a".to_owned(), "\u{4e09}".repeat(85)),
        ("\u{1f600}".repeat(60), "b".to_owned()),
        ("src".to_owned(), "dest".to_owned()),
    ];
    for (left, right) in cases {
        let mut fx = named_fixture(&left, &right);
        let context = fx.ws.capture_folder_context(None);
        let read = revision(&fx);
        execute(
            &mut fx.ws,
            "hotlist.add",
            json!({"both_panes": context, "expected_revision": read}),
        )
        .unwrap_or_else(|error| panic!("{} + {} bytes: {error:?}", left.len(), right.len()));
        let saved = records(&fx);
        assert_eq!(saved.len(), 1);
        let name = &saved[0].name;
        assert!(name.len() <= limit, "{} bytes: {name}", name.len());
        assert_eq!(
            pair_sides(&saved[0]),
            (local(&format!("/{left}")), local(&format!("/{right}")))
        );
        if left.len() + right.len() + 3 <= limit {
            assert_eq!(name, &format!("{left} + {right}"), "short names stay whole");
        } else {
            assert!(name.contains(" + "), "{name}");
            // The shorter side keeps its whole name when it fits its share.
            for short in [&left, &right] {
                if short.len() <= (limit - 3) / 2 {
                    assert!(name.contains(short.as_str()), "{short} kept in {name}");
                }
            }
        }
    }
}
