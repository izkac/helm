//! Project-places task 4.2: discovery follows real folder changes on two workers.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{PaneSide, ProjectPlacesStatus};
use quickthorn_core::project_discovery::PROJECT_DISCOVERY_DEADLINE;
use quickthorn_core::{SessionStore, Workspace};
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

fn mount_at(vfs: &Arc<FakeVfs>, at: &VPath) -> MountTable {
    let mut mounts = MountTable::new();
    mounts.mount(at.clone(), vfs.clone());
    mounts
}

fn root_mount(vfs: &Arc<FakeVfs>) -> MountTable {
    mount_at(vfs, &VPath::root())
}

fn hang_quickthorn(vfs: &FakeVfs, folder: &str) -> HangGate {
    let (rule, gate) = FaultRule::hang(OpKind::MetadataNoFollow);
    vfs.schedule(rule.on_path(&path(&format!("{folder}/.quickthorn"))));
    gate
}

fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(ready(), "condition was not reached");
}

fn wait_listed(workspace: &Workspace, side: PaneSide) {
    let session = workspace
        .column(side)
        .active()
        .file()
        .expect("file tab")
        .session();
    wait_until(|| session.is_complete());
}

fn wait_status(workspace: &Workspace, side: PaneSide, status: ProjectPlacesStatus) {
    wait_until(|| workspace.project_places_state(side).status == status);
}

fn wait_idle(workspace: &Workspace) {
    wait_until(|| workspace.project_discovery_busy() == 0);
}

fn root_of(workspace: &Workspace, side: PaneSide) -> Option<String> {
    workspace
        .project_places_state(side)
        .root
        .map(|root| root.as_str().to_owned())
}

#[test]
fn the_discovery_deadline_is_two_seconds() {
    assert_eq!(PROJECT_DISCOVERY_DEADLINE, Duration::from_secs(2));
}

#[test]
fn hung_discovery_becomes_unavailable_and_listing_still_finishes() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/hung")
            .dir("/hung/.quickthorn")
            .file_with_content("/hung/.quickthorn/places.toml", places("Late"))
            .dir("/free"),
    );
    let gate = hang_quickthorn(&vfs, "/hung");
    let clock = TestClock::new(Duration::ZERO);
    let workspace = Workspace::new_with_clock(
        root_mount(&vfs),
        path("/hung"),
        path("/free"),
        Arc::new(clock.clone()),
    )
    .expect("workspace");
    assert!(
        gate.wait_until_entered(Duration::from_secs(5)),
        "discovery did not reach the hung metadata call"
    );
    wait_listed(&workspace, PaneSide::Left);
    wait_listed(&workspace, PaneSide::Right);
    assert_eq!(
        workspace.project_places_state(PaneSide::Left).status,
        ProjectPlacesStatus::Pending
    );

    clock.advance(PROJECT_DISCOVERY_DEADLINE - Duration::from_millis(1));
    assert_eq!(
        workspace.project_places_state(PaneSide::Left).status,
        ProjectPlacesStatus::Pending
    );
    clock.advance(Duration::from_millis(1));
    assert_eq!(
        workspace.project_places_state(PaneSide::Left).status,
        ProjectPlacesStatus::Unavailable
    );

    gate.release();
    wait_until(|| gate.waiting() == 0);
    wait_idle(&workspace);
    let state = workspace.project_places_state(PaneSide::Left);
    assert_eq!(state.status, ProjectPlacesStatus::Unavailable);
    assert!(
        state.root.is_none(),
        "a late read must not become the project"
    );
}

#[test]
fn two_busy_workers_do_not_start_a_third_and_listing_still_finishes() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/left")
            .dir("/left/.quickthorn")
            .file_with_content("/left/.quickthorn/places.toml", places("Left"))
            .dir("/right")
            .dir("/right/.quickthorn")
            .file_with_content("/right/.quickthorn/places.toml", places("Right"))
            .dir("/next"),
    );
    let next_quickthorn = path("/next/.quickthorn");
    vfs.schedule(
        FaultRule::delay(OpKind::MetadataNoFollow, Duration::ZERO).on_path(&next_quickthorn),
    );
    let left_gate = hang_quickthorn(&vfs, "/left");
    let right_gate = hang_quickthorn(&vfs, "/right");
    let workspace =
        Workspace::new(root_mount(&vfs), path("/left"), path("/right")).expect("workspace");
    assert!(left_gate.wait_until_entered(Duration::from_secs(5)));
    assert!(right_gate.wait_until_entered(Duration::from_secs(5)));
    assert_eq!(workspace.project_discovery_workers(), 2);

    let mut workspace = workspace;
    workspace
        .navigate(PaneSide::Left, path("/next"))
        .expect("navigate");
    wait_listed(&workspace, PaneSide::Left);
    assert_eq!(workspace.project_discovery_workers(), 2);
    assert_eq!(
        vfs.fault_reports()[0].calls_seen,
        0,
        "the queued folder was probed while both workers were busy"
    );
    assert_eq!(left_gate.waiting(), 1);
    assert_eq!(right_gate.waiting(), 1);

    left_gate.release();
    right_gate.release();
    wait_idle(&workspace);
}

#[test]
fn a_superseded_discovery_discards_its_late_result() {
    let local = local_with(
        FakeVfs::builder()
            .dir("/start")
            .dir("/other")
            .dir("/old")
            .dir("/old/.quickthorn")
            .file_with_content("/old/.quickthorn/places.toml", places("Old")),
    );
    let remote = Arc::new(
        FakeVfs::builder()
            .dir("/x")
            .build()
            .with_kind(ProviderKind::Sftp),
    );
    let gate = hang_quickthorn(&local, "/old");
    let mut mounts = root_mount(&local);
    mounts.mount(path("/remote"), remote.clone());
    let mut workspace = Workspace::new(mounts, path("/start"), path("/other")).expect("workspace");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);

    workspace
        .navigate(PaneSide::Left, path("/old"))
        .expect("navigate to the hung project");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    assert_eq!(
        workspace.project_places_state(PaneSide::Left).status,
        ProjectPlacesStatus::Pending
    );

    workspace
        .navigate(PaneSide::Left, path("/remote/x"))
        .expect("navigate to the remote folder");
    assert_eq!(
        workspace.project_places_state(PaneSide::Left).status,
        ProjectPlacesStatus::NotApplicable
    );
    assert_eq!(remote.call_count(OpKind::MetadataNoFollow), 0);
    assert_eq!(remote.call_count(OpKind::ReadBoundedNoFollow), 0);

    gate.release();
    wait_until(|| gate.waiting() == 0);
    wait_idle(&workspace);
    let state = workspace.project_places_state(PaneSide::Left);
    assert_eq!(state.status, ProjectPlacesStatus::NotApplicable);
    assert_ne!(root_of(&workspace, PaneSide::Left).as_deref(), Some("/old"));
}

#[test]
fn navigation_and_tab_switch_follow_the_active_folder() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/proj-a")
            .dir("/proj-a/.quickthorn")
            .file_with_content("/proj-a/.quickthorn/places.toml", places("Alpha"))
            .dir("/proj-b")
            .dir("/proj-b/.quickthorn")
            .file_with_content("/proj-b/.quickthorn/places.toml", places("Beta"))
            .dir("/other"),
    );
    let mut workspace =
        Workspace::new(root_mount(&vfs), path("/proj-a"), path("/other")).expect("workspace");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    assert_eq!(
        root_of(&workspace, PaneSide::Left).as_deref(),
        Some("/proj-a")
    );

    workspace.new_tab(PaneSide::Left).expect("second tab");
    workspace
        .navigate(PaneSide::Left, path("/proj-b"))
        .expect("navigate the new tab");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    assert_eq!(
        root_of(&workspace, PaneSide::Left).as_deref(),
        Some("/proj-b")
    );

    workspace
        .set_active_tab(PaneSide::Left, 0)
        .expect("switch back");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    assert_eq!(
        root_of(&workspace, PaneSide::Left).as_deref(),
        Some("/proj-a")
    );

    workspace.next_tab(PaneSide::Left).expect("next tab");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    assert_eq!(
        root_of(&workspace, PaneSide::Left).as_deref(),
        Some("/proj-b")
    );
}

#[test]
fn opening_a_saved_session_discovers_the_restored_folder() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/start")
            .dir("/proj")
            .dir("/proj/.quickthorn")
            .file_with_content("/proj/.quickthorn/places.toml", places("Saved"))
            .dir("/other"),
    );
    let directory = tempfile::tempdir().expect("tempdir");
    let session_path = directory.path().join("session.toml");
    let mut workspace =
        Workspace::new(root_mount(&vfs), path("/start"), path("/other")).expect("workspace");
    workspace
        .navigate(PaneSide::Left, path("/proj"))
        .expect("navigate");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    workspace.set_session_store(SessionStore::at(&session_path));
    workspace.flush_session().expect("flush");
    drop(workspace);

    let restored = Workspace::open_from_session(
        root_mount(&vfs),
        SessionStore::at(&session_path),
        path("/start"),
    )
    .expect("restore");
    wait_status(&restored, PaneSide::Left, ProjectPlacesStatus::Active);
    assert_eq!(root_of(&restored, PaneSide::Left).as_deref(), Some("/proj"));
}

#[test]
fn restoring_into_a_live_workspace_discovers_the_restored_folder() {
    let vfs = local_with(
        FakeVfs::builder()
            .dir("/start")
            .dir("/proj")
            .dir("/proj/.quickthorn")
            .file_with_content("/proj/.quickthorn/places.toml", places("Saved"))
            .dir("/other"),
    );
    let directory = tempfile::tempdir().expect("tempdir");
    let session_path = directory.path().join("session.toml");
    let mut first =
        Workspace::new(root_mount(&vfs), path("/start"), path("/other")).expect("workspace");
    first
        .navigate(PaneSide::Left, path("/proj"))
        .expect("navigate");
    wait_status(&first, PaneSide::Left, ProjectPlacesStatus::Active);
    first.set_session_store(SessionStore::at(&session_path));
    first.flush_session().expect("flush");
    drop(first);

    let mut workspace =
        Workspace::new(root_mount(&vfs), path("/start"), path("/other")).expect("workspace");
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::None);
    workspace
        .restore_session_with_auto_reconnect(SessionStore::at(&session_path), path("/start"), None)
        .expect("restore");
    assert_eq!(
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file tab")
            .path()
            .display(),
        "/proj"
    );
    wait_status(&workspace, PaneSide::Left, ProjectPlacesStatus::Active);
    assert_eq!(
        root_of(&workspace, PaneSide::Left).as_deref(),
        Some("/proj")
    );
}
