//! Durable recent folders through the public `Workspace` API (go-to-search
//! task 1.3). Two workspaces on one temp directory stand in for two Quickthorn
//! processes; dropping a workspace and opening a new one is a restart.
#![allow(clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, FolderSearchArgs, FolderSearchSource, PaneSide, QueryResult,
    SuggestionSettingsTransition,
};
use quickthorn_core::recent_folders::{RecentStatus, CORRUPT_FILE_NAME, FILE_NAME};
use quickthorn_core::suggestions::{
    FixedSuggestionsProbe, FixedUtcDay, SuggestionRoots, SuggestionTimings,
    SuggestionsAttachOptions,
};
use quickthorn_core::Workspace;
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;

const FOLDERS: [&str; 6] = ["/home", "/a", "/b", "/c", "/scratch", "/new"];

struct RootVolume;

impl quickthorn_platform::drives::DriveProbe for RootVolume {
    fn probe(&self) -> quickthorn_platform::drives::DriveSnapshot {
        quickthorn_platform::drives::DriveSnapshot {
            entries: vec![quickthorn_platform::drives::DriveEntry {
                root: volume_root("/"),
                label: "root".into(),
                kind: quickthorn_platform::drives::VolumeKind::Local,
                media: quickthorn_platform::drives::MediaKind::Fixed,
                access: quickthorn_platform::drives::DriveAccess::Reachable,
                total_bytes: None,
                available_bytes: None,
                smb_identity: None,
            }],
            errors: Vec::new(),
        }
    }
}

fn volume_root(virtual_path: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(virtual_path.replace('/', "\\"))
    } else {
        PathBuf::from(virtual_path)
    }
}

/// A workspace at `/home` with the suggestions store (and so the recents
/// store beside it) attached in `dir`. `/scratch` is the temp folder.
fn open(dir: &Path) -> Workspace {
    open_with(
        dir,
        quickthorn_vfs::ProviderKind::Local,
        SuggestionTimings::default(),
    )
}

fn open_with(
    dir: &Path,
    kind: quickthorn_vfs::ProviderKind,
    timings: SuggestionTimings,
) -> Workspace {
    let mut builder = FakeVfs::builder();
    for folder in FOLDERS {
        builder = builder.dir(folder);
    }
    let vfs = Arc::new(builder.build().with_kind(kind));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let mut ws = Workspace::new_with_drives(
        mounts,
        VPath::parse("/home").expect("left"),
        VPath::parse("/home").expect("right"),
        quickthorn_platform::drives::DriveCache::new(Box::new(RootVolume)),
    )
    .expect("workspace");
    ws.drives().read();
    ws.set_settings_store(quickthorn_core::SettingsStore::at(
        dir.join("settings.toml"),
    ));
    ws.attach_suggestions_store(
        dir.join("folder-suggestions.toml"),
        SuggestionsAttachOptions {
            probe: FixedSuggestionsProbe::new(true, false, false),
            day: Arc::new(FixedUtcDay(20_000)),
            clock: Arc::new(quickthorn_core::SystemClock),
            trace: None,
            roots: SuggestionRoots {
                temp: vec![volume_root("/scratch")],
                trash: Vec::new(),
                data_dir: volume_root("/no-data"),
                home: volume_root("/no-home"),
            },
            background_tick: None,
            timings,
        },
    )
    .expect("attach suggestions");
    settle(&ws);
    ws
}

/// One favorite, so clear and off can be checked to leave favorites alone.
fn attach_favorite(ws: &mut Workspace, dir: &Path) {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<quickthorn_api::FavoriteRecord>,
        group: Vec<quickthorn_api::FavoriteGroup>,
    }
    let store = quickthorn_core::FavoriteStore::at(dir.join("hotlist.toml"));
    let favorite = quickthorn_api::FavoriteRecord::folder(
        "fav-a",
        "Alpha",
        quickthorn_core::favorite_local_target(&VPath::parse("/a").expect("path")),
    );
    std::fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: vec![favorite],
            group: Vec::new(),
        })
        .expect("favorites document"),
    )
    .expect("seed favorites");
    ws.attach_hotlist_store(store).expect("attach favorites");
    assert_eq!(ws.hotlist().entries().len(), 1, "favorite saved");
}

fn instant() -> SuggestionTimings {
    SuggestionTimings {
        debounce: Duration::ZERO,
        force_after: Duration::ZERO,
        recheck: Duration::from_secs(3600),
    }
}

fn settle(ws: &Workspace) {
    let session = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file tab")
        .session();
    let until = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing must finish");
}

fn visit(ws: &mut Workspace, path: &str) {
    ws.navigate(PaneSide::Left, VPath::parse(path).expect("path"))
        .expect("visit");
    settle(ws);
}

fn recents(ws: &Workspace) -> Vec<String> {
    ws.folder_search(FolderSearchArgs {
        source: FolderSearchSource::Recent,
        ..Default::default()
    })
    .expect("recent query")
    .rows
    .iter()
    .map(|row| row.path.as_str().to_owned())
    .collect()
}

fn execute(ws: &mut Workspace, command: serde_json::Value) -> Option<QueryResult> {
    let command: Command = serde_json::from_value(command).expect("wire command");
    let registry = quickthorn_core::build_registry().expect("registry");
    quickthorn_core::handle_command(ws, &registry, command).expect("command")
}

#[test]
fn recents_survive_a_restart_newest_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut ws = open(dir.path());
    for folder in ["/a", "/b", "/c"] {
        visit(&mut ws, folder);
    }
    ws.flush_suggestions().expect("flush");
    assert!(dir.path().join(FILE_NAME).exists(), "the store is written");
    drop(ws);

    let ws = open(dir.path());
    assert_eq!(recents(&ws), ["/c", "/b", "/a"]);
}

#[test]
fn ineligible_visits_stay_in_memory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut ws = open(dir.path());
    visit(&mut ws, "/scratch");
    visit(&mut ws, "/a");
    ws.flush_suggestions().expect("flush");
    assert_eq!(recents(&ws), ["/a", "/scratch"]);
    drop(ws);

    // A folder on a non-local provider (SFTP) never reaches the file.
    let mut remote = open_with(
        dir.path(),
        quickthorn_vfs::ProviderKind::Sftp,
        SuggestionTimings::default(),
    );
    visit(&mut remote, "/b");
    remote.flush_suggestions().expect("remote flush");
    drop(remote);

    assert_eq!(recents(&open(dir.path())), ["/a"]);
}

#[test]
fn the_ui_poll_never_saves_recents() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut ws = open_with(dir.path(), quickthorn_vfs::ProviderKind::Local, instant());
    visit(&mut ws, "/a");
    ws.folder_search(FolderSearchArgs::default())
        .expect("promote");
    ws.poll_folder_work();
    assert!(
        !dir.path().join(FILE_NAME).exists(),
        "a due save waits for the background thread or a flush"
    );
    ws.flush_suggestions().expect("flush");
    assert!(dir.path().join(FILE_NAME).exists());
}

#[test]
fn clear_without_a_writer_reports_the_file_it_kept() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut seed = open(dir.path());
    visit(&mut seed, "/a");
    seed.flush_suggestions().expect("seed");
    drop(seed);
    // Group 3 review nit: every leftover sibling is reported, not only the file.
    let corrupt = dir
        .path()
        .join(quickthorn_core::recent_folders::CORRUPT_FILE_NAME);
    let temp = dir.path().join(format!("{FILE_NAME}.123-1.tmp"));
    std::fs::write(&corrupt, "old").expect("corrupt copy");
    std::fs::write(&temp, "partial").expect("temp file");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(
            dir.path()
                .join(quickthorn_core::recent_folders::LOCK_FILE_NAME),
        )
        .expect("lock file");
    lock.try_lock().expect("lock is free");
    // The writer cannot open while another process holds the lock.
    let ws = open(dir.path());
    drop(lock);
    assert_eq!(ws.recent_folders_status(), None);
    assert_eq!(
        ws.clear_recent_folders(),
        SuggestionSettingsTransition::Remaining {
            paths: [dir.path().join(FILE_NAME), corrupt, temp]
                .iter()
                .map(|path| path.display().to_string())
                .collect()
        }
    );
    assert!(dir.path().join(FILE_NAME).exists());
}

#[test]
fn two_processes_share_one_list() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut desktop = open(dir.path());
    let mut tui = open(dir.path());
    visit(&mut desktop, "/a");
    desktop.flush_suggestions().expect("desktop flush");
    visit(&mut tui, "/b");
    tui.flush_suggestions().expect("tui flush");
    assert_eq!(recents(&tui), ["/b", "/a"]);
    visit(&mut desktop, "/c");
    desktop.flush_suggestions().expect("desktop second flush");
    assert_eq!(recents(&desktop), ["/c", "/b", "/a"]);
}

#[test]
fn clear_in_one_process_is_not_undone_by_another() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut seed = open(dir.path());
    visit(&mut seed, "/a");
    seed.flush_suggestions().expect("seed");
    drop(seed);

    let desktop = open(dir.path());
    let mut tui = open(dir.path());
    assert_eq!(recents(&tui), ["/a"]);
    visit(&mut tui, "/new");
    assert_eq!(
        desktop.clear_recent_folders(),
        SuggestionSettingsTransition::Deleted {}
    );
    assert!(recents(&desktop).is_empty());
    assert!(!dir.path().join(FILE_NAME).exists());
    tui.flush_suggestions().expect("tui flush after clear");
    assert!(
        recents(&tui).is_empty(),
        "cleared and unsaved folders are gone"
    );
    assert!(
        !dir.path().join(FILE_NAME).exists(),
        "nothing is written back"
    );
    drop((desktop, tui));
    assert!(recents(&open(dir.path())).is_empty());
}

#[test]
fn clear_command_reports_its_outcome() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut ws = open(dir.path());
    attach_favorite(&mut ws, dir.path());
    visit(&mut ws, "/a");
    ws.flush_suggestions().expect("flush");
    let result = execute(
        &mut ws,
        json!({"Execute": {"id": "folders.recent_clear", "args": null}}),
    );
    assert_eq!(ws.hotlist().entries().len(), 1, "favorites remain");
    assert_eq!(
        result,
        Some(QueryResult::RecentFoldersCleared(
            SuggestionSettingsTransition::Deleted {}
        ))
    );
    assert!(!dir.path().join(FILE_NAME).exists());
}

#[test]
fn turning_recents_off_deletes_the_store_and_reports_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut ws = open(dir.path());
    attach_favorite(&mut ws, dir.path());
    visit(&mut ws, "/a");
    ws.flush_suggestions().expect("flush");
    let result = execute(
        &mut ws,
        json!({"UpdateSettings": {"record_recent_folders": false}}),
    );
    assert_eq!(ws.hotlist().entries().len(), 1, "favorites remain");
    let Some(QueryResult::SuggestionSettingsUpdated { recent_folders, .. }) = result else {
        panic!("settings outcome expected: {result:?}");
    };
    assert_eq!(
        recent_folders,
        Some(SuggestionSettingsTransition::Deleted {})
    );
    assert!(!dir.path().join(FILE_NAME).exists());
    assert!(recents(&ws).is_empty());
    visit(&mut ws, "/b");
    ws.flush_suggestions().expect("flush while off");
    assert!(!dir.path().join(FILE_NAME).exists(), "off writes nothing");
}

#[test]
fn a_forgotten_folder_stays_forgotten_after_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut ws = open(dir.path());
    visit(&mut ws, "/a");
    visit(&mut ws, "/b");
    ws.flush_suggestions().expect("flush");
    let target = quickthorn_core::favorite_local_target(&VPath::parse("/a").expect("path"));
    ws.forget_suggestion(&target, false, &[]).expect("forget");
    ws.flush_suggestions().expect("flush forget");
    drop(ws);
    assert_eq!(recents(&open(dir.path())), ["/b"]);
}

#[test]
fn damaged_store_is_moved_aside_and_browsing_works() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join(FILE_NAME), "not toml [").expect("fixture");
    let mut ws = open(dir.path());
    assert!(
        matches!(
            ws.recent_folders_status(),
            Some(RecentStatus::RecoveredFromCorruption { .. })
        ),
        "status: {:?}",
        ws.recent_folders_status()
    );
    assert!(dir.path().join(CORRUPT_FILE_NAME).exists());
    assert!(recents(&ws).is_empty());
    visit(&mut ws, "/a");
    ws.flush_suggestions().expect("flush");
    drop(ws);
    assert_eq!(recents(&open(dir.path())), ["/a"]);
}
