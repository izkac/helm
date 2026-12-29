//! KF18: shared Show must return a real arrival receipt, not Execute/null.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, ApiErrorKind, CapturedFolderPane, Command, FolderOpenResult, FolderWorkStatus,
    PaneSide, ProjectPlacesStatus, Query, QueryResult,
};
use quickthorn_core::{build_registry, default_keymap, handle_command, handle_query, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, HangGate, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath, VfsError, VfsProvider};
use serde_json::json;

const FILE: &str = "/project/.quickthorn/places.toml";
const BYTES: &[u8] = b"version = 2\n";

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("fixture path")
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(ready(), "fixture condition was not reached");
}

fn fixture(left: &str) -> (Arc<FakeVfs>, Workspace) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/project")
            .dir("/project/work")
            .file("/project/work/origin.txt", 1)
            .dir("/project/.quickthorn")
            .file("/project/.quickthorn/a-before.txt", 1)
            .file_with_content(FILE, BYTES)
            .dir("/other")
            .file("/other/other.txt", 1)
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let workspace = Workspace::new(mounts, path(left), path("/other")).expect("workspace");
    until(|| {
        workspace.project_places_state(PaneSide::Left).status == ProjectPlacesStatus::Invalid
            && [PaneSide::Left, PaneSide::Right].into_iter().all(|side| {
                workspace
                    .column(side)
                    .active()
                    .file()
                    .expect("file tab")
                    .session()
                    .is_complete()
            })
    });
    (vfs, workspace)
}

fn show(
    workspace: &mut Workspace,
    context: CapturedFolderPane,
) -> Result<FolderOpenResult, ApiError> {
    let result = handle_command(
        workspace,
        &build_registry().expect("registry"),
        Command::Execute {
            id: "hotlist.project_show_file".into(),
            binding_chord: None,
            args: json!({ "context": context }),
        },
    )?;
    assert!(
        matches!(result, Some(QueryResult::FolderOpen(_))),
        "KF18: Show must return a typed FolderOpen receipt, got {result:?}"
    );
    match result {
        Some(QueryResult::FolderOpen(receipt)) => Ok(receipt),
        _ => unreachable!("asserted receipt shape"),
    }
}

fn settle(workspace: &mut Workspace, receipt: &FolderOpenResult) -> FolderOpenResult {
    workspace
        .wait_folder_open(&receipt.intent, Duration::from_secs(5))
        .expect("arrival")
}

fn assert_arrival(workspace: &Workspace, tab: quickthorn_api::TabId) {
    let file = workspace
        .find_tab(tab)
        .expect("captured tab")
        .file()
        .expect("file tab");
    assert_eq!(file.path(), &path("/project/.quickthorn"));
    let listing = file.query_window(0, 50);
    assert!(listing.complete, "success must wait for the actual listing");
    assert_eq!(
        listing
            .rows
            .iter()
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>(),
        ["..", "a-before.txt", "places.toml"]
    );
    assert_eq!(
        listing.rows[listing.cursor_index.expect("cursor") as usize].name,
        "places.toml"
    );
}

fn assert_read_only(vfs: &FakeVfs) {
    assert_eq!(
        vfs.call_count(OpKind::Write) + vfs.call_count(OpKind::WriteChunk),
        0
    );
    assert_eq!(
        vfs.read_bounded_no_follow(&path(FILE), BYTES.len())
            .expect("project bytes"),
        BYTES
    );
}

fn state(workspace: &mut Workspace) -> serde_json::Value {
    let panes = [PaneSide::Left, PaneSide::Right].map(|side| {
        workspace
            .column(side)
            .active()
            .file()
            .expect("file")
            .query_window(0, 50)
    });
    let session = handle_query(
        Some(workspace),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        Query::Workspace,
    )
    .expect("workspace state");
    json!({ "workspace": session, "panes": panes })
}

#[test]
fn kf18_show_returns_shared_receipt_and_lands_in_captured_pane_despite_focus_change() {
    let (vfs, mut workspace) = fixture("/project/work");
    let context = workspace.capture_folder_pane(PaneSide::Left);
    let other = workspace
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("other")
        .query_window(0, 50);
    workspace.set_active_side(PaneSide::Right);
    let receipt = show(&mut workspace, context.clone()).expect("accepted Show");
    assert!(!receipt.intent.is_empty());
    let arrival = settle(&mut workspace, &receipt);
    assert_eq!(arrival.status, FolderWorkStatus::Opened);
    assert_eq!(arrival.tab, Some(context.tab));
    assert_arrival(&workspace, context.tab);
    assert_eq!(
        workspace
            .column(PaneSide::Right)
            .active()
            .file()
            .expect("other")
            .query_window(0, 50),
        other
    );
    assert_read_only(&vfs);
}

#[test]
fn kf18_show_already_in_quickthorn_still_lands_on_places_with_a_fresh_receipt() {
    let (vfs, mut workspace) = fixture("/project/.quickthorn");
    let mut intents = Vec::new();
    for _ in 0..2 {
        let context = workspace.capture_folder_pane(PaneSide::Left);
        let first = workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .session()
            .resolve_id_at(0)
            .0;
        workspace
            .column_mut(PaneSide::Left)
            .active_mut()
            .file_mut()
            .expect("file")
            .set_cursor(first);
        let receipt = show(&mut workspace, context.clone()).expect("same-folder Show");
        let arrival = settle(&mut workspace, &receipt);
        assert!(matches!(
            arrival.status,
            FolderWorkStatus::Opened | FolderWorkStatus::Unchanged
        ));
        assert_arrival(&workspace, context.tab);
        intents.push(arrival.intent);
    }
    assert_ne!(intents[0], intents[1]);
    assert_read_only(&vfs);
}

#[test]
fn kf21_show_reveals_places_when_the_existing_quickthorn_view_filters_it_out() {
    let (vfs, mut workspace) = fixture("/project/.quickthorn");
    workspace.quick_filter("a-before").expect("exclude places");
    let context = workspace.capture_folder_pane(PaneSide::Left);
    let before = workspace
        .find_tab(context.tab)
        .expect("captured tab")
        .file()
        .expect("file")
        .query_window(0, 50);
    assert!(!before.rows.iter().any(|row| row.name == "places.toml"));
    let receipt = show(&mut workspace, context.clone()).expect("Show accepted");
    let arrival = settle(&mut workspace, &receipt);
    assert_eq!(arrival.status, FolderWorkStatus::Opened);
    assert_arrival(&workspace, context.tab);
    assert_read_only(&vfs);
}

#[test]
fn kf21_show_cannot_succeed_when_places_disappears_before_the_arrival_listing() {
    let (vfs, mut workspace) = fixture("/project/work");
    let context = workspace.capture_folder_pane(PaneSide::Left);
    vfs.delete(&path(FILE), quickthorn_vfs::DeleteMode::Single)
        .expect("teammate removes file");
    let receipt = show(&mut workspace, context).expect("directory navigation accepted");
    let mut arrival = receipt.clone();
    until(|| {
        arrival = workspace
            .folder_open_result(&receipt.intent)
            .expect("retained receipt");
        arrival.status != FolderWorkStatus::Pending
    });
    assert_eq!(arrival.status, FolderWorkStatus::Failed);
    let error = arrival.error.expect("typed missing cursor target failure");
    assert_eq!(error.kind, ApiErrorKind::Vfs);
    assert!(error
        .target
        .as_deref()
        .is_some_and(|target| target.ends_with("/places.toml")));
}

#[test]
fn kf18_show_refusal_keeps_typed_vfs_error_and_panes_unchanged() {
    let (vfs, mut workspace) = fixture("/project/work");
    let context = workspace.capture_folder_pane(PaneSide::Left);
    let before = state(&mut workspace);
    vfs.schedule(
        FaultRule::fail(
            OpKind::Metadata,
            VfsError::NotFound {
                path: "/project/.quickthorn".into(),
            },
        )
        .on_path(&path("/project/.quickthorn")),
    );
    let error = show(&mut workspace, context).expect_err("missing .quickthorn must refuse");
    assert_eq!(error.kind, ApiErrorKind::Vfs);
    assert_eq!(state(&mut workspace), before);
    assert_read_only(&vfs);
}

#[test]
fn kf18_show_stale_capture_cannot_navigate_the_new_route() {
    let (vfs, mut workspace) = fixture("/project/work");
    let context = workspace.capture_folder_pane(PaneSide::Left);
    workspace
        .navigate(PaneSide::Left, path("/project"))
        .expect("user navigation");
    until(|| {
        workspace.project_places_state(PaneSide::Left).status == ProjectPlacesStatus::Invalid
            && workspace
                .column(PaneSide::Left)
                .active()
                .file()
                .expect("file")
                .session()
                .is_complete()
    });
    let before = state(&mut workspace);
    let error = show(&mut workspace, context).expect_err("stale capture");
    assert_eq!(error.kind, ApiErrorKind::FolderTargetStale);
    assert_eq!(state(&mut workspace), before);
    assert_read_only(&vfs);
}

struct Release(HangGate);
impl Drop for Release {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[test]
fn kf18_show_late_listing_failure_retains_the_typed_failure_receipt() {
    let (vfs, mut workspace) = fixture("/project/work");
    vfs.schedule(
        FaultRule::fail(
            OpKind::List,
            VfsError::NotFound {
                path: "/project/.quickthorn".into(),
            },
        )
        .on_path(&path("/project/.quickthorn")),
    );
    let context = workspace.capture_folder_pane(PaneSide::Left);
    let receipt = show(&mut workspace, context.clone()).expect("accepted Show");
    let mut result = receipt.clone();
    until(|| {
        result = workspace
            .folder_open_result(&receipt.intent)
            .expect("retained receipt");
        result.status != FolderWorkStatus::Pending
    });
    assert_eq!(result.status, FolderWorkStatus::Failed);
    assert_eq!(
        result.error.expect("typed late failure").kind,
        ApiErrorKind::Vfs
    );
    assert_eq!(result.tab, Some(context.tab));
    assert_read_only(&vfs);
}

#[test]
fn kf18_show_stays_pending_until_listing_and_cursor_are_ready() {
    let (vfs, mut workspace) = fixture("/project/work");
    let (rule, gate) = FaultRule::hang(OpKind::List);
    let release = Release(gate);
    vfs.schedule(rule.on_path(&path("/project/.quickthorn")));
    let context = workspace.capture_folder_pane(PaneSide::Left);
    let receipt = show(&mut workspace, context.clone()).expect("accepted Show");
    assert_eq!(receipt.status, FolderWorkStatus::Pending);
    assert!(release.0.wait_until_entered(Duration::from_secs(5)));
    assert_eq!(
        workspace
            .folder_open_result(&receipt.intent)
            .expect("pending receipt")
            .status,
        FolderWorkStatus::Pending
    );
    release.0.release();
    assert_eq!(
        settle(&mut workspace, &receipt).status,
        FolderWorkStatus::Opened
    );
    assert_arrival(&workspace, context.tab);
    assert_read_only(&vfs);
}

#[test]
fn kf18_show_cancelled_before_arrival_cannot_report_success() {
    let (vfs, mut workspace) = fixture("/project/work");
    let (rule, gate) = FaultRule::hang(OpKind::Metadata);
    let release = Release(gate);
    // Resolution checks metadata once; stop the asynchronous open's second check.
    vfs.schedule(rule.on_path(&path("/project/.quickthorn")).after_calls(1));
    let context = workspace.capture_folder_pane(PaneSide::Left);
    let before = state(&mut workspace);
    let receipt = show(&mut workspace, context).expect("accepted Show");
    assert!(release.0.wait_until_entered(Duration::from_secs(5)));
    workspace
        .cancel_folder_work(&receipt.intent)
        .expect("cancel");
    release.0.release();
    assert_eq!(
        workspace
            .folder_open_result(&receipt.intent)
            .expect("cancelled receipt")
            .status,
        FolderWorkStatus::Cancelled
    );
    assert_eq!(state(&mut workspace), before);
    assert_read_only(&vfs);
}
