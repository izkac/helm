//! Project-places task 4.4: `navigation.project_places` gates discovery.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{Command, PaneSide, ProjectPlacesStatus};
use quickthorn_core::project_discovery::PROJECT_DISCOVERY_DEADLINE;
use quickthorn_core::{build_registry, handle_command, SettingsStore, Workspace, SCHEMA_VERSION};
use quickthorn_platform::drives::DriveCache;
use quickthorn_testkit::{FakeVfs, FaultRule, HangGate, OpKind, TestClock};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("path")
}

fn places(label: &str) -> Vec<u8> {
    format!("version = 1\n\n[[place]]\nlabel = \"{label}\"\ntarget = \".\"\n").into_bytes()
}

fn local_with(builder: quickthorn_testkit::FakeVfsBuilder) -> Arc<FakeVfs> {
    Arc::new(builder.build().with_kind(ProviderKind::Local))
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(ready(), "condition was not reached");
}

fn discovery_calls(vfs: &FakeVfs) -> (u64, u64) {
    (
        vfs.call_count(OpKind::MetadataNoFollow),
        vfs.call_count(OpKind::ReadBoundedNoFollow),
    )
}

fn store_with(body: &str) -> (tempfile::TempDir, SettingsStore) {
    let dir = tempfile::tempdir().expect("settings dir");
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    std::fs::write(store.path(), body).expect("write settings");
    (dir, store)
}

fn open_with(vfs: &Arc<FakeVfs>, left: &str, right: &str, store: SettingsStore) -> Workspace {
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    open_with_clock(vfs, left, right, store, clock)
}

fn open_with_clock(
    vfs: &Arc<FakeVfs>,
    left: &str,
    right: &str,
    store: SettingsStore,
    clock: Arc<TestClock>,
) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    Workspace::new_with_clock_drives_and_settings(
        mounts,
        path(left),
        path(right),
        clock,
        DriveCache::native(),
        Some(store),
    )
    .expect("workspace")
}

fn update_project_places(workspace: &mut Workspace, enabled: bool) {
    let command: Command = serde_json::from_str(&format!(
        r#"{{"UpdateSettings":{{"project_places":{enabled}}}}}"#
    ))
    .expect("settings command");
    let registry = build_registry().expect("registry");
    handle_command(workspace, &registry, command).expect("update project places");
}

fn hang_quickthorn(vfs: &FakeVfs, folder: &str) -> HangGate {
    let (rule, gate) = FaultRule::hang(OpKind::MetadataNoFollow);
    vfs.schedule(rule.on_path(&path(&format!("{folder}/.quickthorn"))));
    gate
}

fn project_tree() -> Arc<FakeVfs> {
    local_with(
        FakeVfs::builder()
            .dir("/left")
            .dir("/left/.quickthorn")
            .file_with_content("/left/.quickthorn/places.toml", places("Left"))
            .dir("/right")
            .dir("/right/.quickthorn")
            .file_with_content("/right/.quickthorn/places.toml", places("Right")),
    )
}

#[test]
fn an_absent_key_stays_enabled_and_is_written_back_as_true() {
    let body = format!("version = {SCHEMA_VERSION}\n");
    let (_dir, store) = store_with(&body);
    let loaded = store.load().expect("legacy settings still load");
    store.save(&loaded).expect("write the loaded settings back");
    let text = std::fs::read_to_string(store.path()).expect("read settings");
    assert!(
        text.contains("project_places = true"),
        "an absent key stays enabled and the saved file says so"
    );
}

#[test]
fn a_false_value_round_trips() {
    let body = format!("version = {SCHEMA_VERSION}\n\n[navigation]\nproject_places = false\n");
    let (_dir, store) = store_with(&body);
    let loaded = store
        .load()
        .expect("navigation.project_places is a settings key");
    store.save(&loaded).expect("save the loaded false value");
    let text = std::fs::read_to_string(store.path()).expect("read settings");
    assert!(
        text.contains("project_places = false"),
        "false must survive a load and save"
    );
}

#[test]
fn disabled_discovery_makes_no_provider_calls_and_reports_disabled() {
    let vfs = project_tree();
    let body = format!("version = {SCHEMA_VERSION}\n\n[navigation]\nproject_places = false\n");
    let (_dir, store) = store_with(&body);
    let workspace = open_with(&vfs, "/left", "/right", store);
    wait_until(|| {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .all(|side| workspace.project_places_state(side).status != ProjectPlacesStatus::Pending)
    });

    for side in [PaneSide::Left, PaneSide::Right] {
        let state = workspace.project_places_state(side);
        assert_eq!(state.status, ProjectPlacesStatus::Disabled);
        assert!(state.root.is_none());
        assert!(state.file.is_none());
    }
    assert_eq!(discovery_calls(&vfs), (0, 0));
}

#[test]
fn reenabling_walks_each_pane_from_disabled_through_pending_to_active() {
    let vfs = project_tree();
    let left_gate = hang_quickthorn(&vfs, "/left");
    let right_gate = hang_quickthorn(&vfs, "/right");
    let body = format!("version = {SCHEMA_VERSION}\n\n[navigation]\nproject_places = false\n");
    let (_dir, store) = store_with(&body);
    let mut workspace = open_with(&vfs, "/left", "/right", store);
    assert_eq!(discovery_calls(&vfs), (0, 0));
    for side in [PaneSide::Left, PaneSide::Right] {
        assert_eq!(
            workspace.project_places_state(side).status,
            ProjectPlacesStatus::Disabled
        );
    }

    update_project_places(&mut workspace, true);
    wait_until(|| {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .all(|side| workspace.project_places_state(side).status == ProjectPlacesStatus::Pending)
    });

    left_gate.release();
    right_gate.release();
    wait_until(|| {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .all(|side| workspace.project_places_state(side).status == ProjectPlacesStatus::Active)
    });
    let calls = discovery_calls(&vfs);
    assert!(calls.0 > 0);
    assert!(calls.1 > 0);
}

#[test]
fn disabling_an_open_probe_makes_no_further_call_and_stays_disabled() {
    let vfs = project_tree();
    let left_gate = hang_quickthorn(&vfs, "/left");
    let right_gate = hang_quickthorn(&vfs, "/right");
    let clock = Arc::new(TestClock::new(Duration::ZERO));
    let body = format!("version = {SCHEMA_VERSION}\n\n[navigation]\nproject_places = true\n");
    let (_dir, store) = store_with(&body);
    let mut workspace = open_with_clock(&vfs, "/left", "/right", store, Arc::clone(&clock));
    assert!(
        left_gate.wait_until_entered(Duration::from_secs(5)),
        "the left probe did not reach the provider"
    );
    assert!(
        right_gate.wait_until_entered(Duration::from_secs(5)),
        "the right probe did not reach the provider"
    );
    let inside = discovery_calls(&vfs);

    update_project_places(&mut workspace, false);
    clock.advance(PROJECT_DISCOVERY_DEADLINE);
    for side in [PaneSide::Left, PaneSide::Right] {
        assert_eq!(
            workspace.project_places_state(side).status,
            ProjectPlacesStatus::Disabled
        );
    }
    assert_eq!(discovery_calls(&vfs), inside);

    left_gate.release();
    right_gate.release();
    wait_until(|| left_gate.waiting() == 0 && right_gate.waiting() == 0);
    wait_until(|| workspace.project_discovery_busy() == 0);
    assert_eq!(
        discovery_calls(&vfs),
        inside,
        "a call already inside the provider may finish, and then discovery stops"
    );
    for side in [PaneSide::Left, PaneSide::Right] {
        let state = workspace.project_places_state(side);
        assert_eq!(state.status, ProjectPlacesStatus::Disabled);
        assert!(state.root.is_none());
        assert!(state.file.is_none());
    }

    let cleared = discovery_calls(&vfs);
    update_project_places(&mut workspace, true);
    wait_until(|| {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .all(|side| workspace.project_places_state(side).status == ProjectPlacesStatus::Active)
    });
    wait_until(|| workspace.project_discovery_busy() == 0);
    let again = discovery_calls(&vfs);
    assert!(
        again.0 > cleared.0 && again.1 > cleared.1,
        "the interrupted walk must not leave a cache record that answers the next discovery"
    );
}
