//! `Workspace::reveal_path` / `reveal_nearest`: open a folder with the cursor
//! on one item, report a missing item, and refuse an unavailable location
//! without touching either pane.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{PaneSide, WindowResult};
use quickthorn_core::{
    build_registry, handle_command, CoreError, ListingSession, RevealOutcome, Workspace,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath, VfsError};
use serde_json::json;

fn vp(path: &str) -> VPath {
    VPath::parse(path).unwrap()
}

fn wait_listing(session: &ListingSession) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
}

fn fixture() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .dir("/")
            .dir("/Pictures")
            .dir("/Pictures/Lisbon")
            .file("/Pictures/Lisbon/IMG_1.jpg", 1)
            .file("/Pictures/Lisbon/IMG_2.jpg", 1)
            .hidden_file("/Pictures/Lisbon/.secret.jpg", 1)
            .dir("/Work")
            .file("/Work/a.txt", 1)
            .build(),
    )
}

/// `vfs` mounted at `/C` only, so `/E/...` has no mount at all. Fault
/// paths are provider-relative: `/C/Pictures` is `/Pictures` there.
fn workspace(vfs: Arc<FakeVfs>, left: &str) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(vp("/C"), vfs);
    let ws = Workspace::new(mounts, vp(left), vp("/C/Work")).unwrap();
    for side in [PaneSide::Left, PaneSide::Right] {
        wait_listing(ws.column(side).active().file().unwrap().session());
    }
    ws
}

fn window(ws: &Workspace, side: PaneSide) -> WindowResult {
    let file = ws.column(side).active().file().unwrap();
    wait_listing(file.session());
    file.query_window(0, u32::MAX)
}

fn cursor_name(ws: &Workspace, side: PaneSide) -> Option<String> {
    let rendered = window(ws, side);
    rendered
        .cursor_index
        .and_then(|index| rendered.rows.get(index as usize))
        .map(|row| row.name.clone())
}

fn marked(ws: &Workspace, side: PaneSide) -> BTreeSet<String> {
    window(ws, side)
        .rows
        .iter()
        .filter(|row| row.selected)
        .map(|row| row.name.clone())
        .collect()
}

fn path(ws: &Workspace, side: PaneSide) -> VPath {
    ws.column(side).active().file().unwrap().path().clone()
}

fn back_len(ws: &Workspace, side: PaneSide) -> usize {
    ws.column(side).active().history().back().len()
}

/// Everything about a pane a refused reveal must leave alone.
fn pane_state(ws: &Workspace, side: PaneSide) -> (VPath, Option<String>, usize) {
    (path(ws, side), cursor_name(ws, side), back_len(ws, side))
}

#[test]
fn reveal_path_opens_parent_with_cursor_on_leaf_and_one_history_push() {
    let mut ws = workspace(fixture(), "/C/Work");
    let right = pane_state(&ws, PaneSide::Right);
    let back = back_len(&ws, PaneSide::Left);

    let outcome = ws
        .reveal_path(
            PaneSide::Left,
            vp("/C/Pictures/Lisbon"),
            OsStr::new("IMG_2.jpg"),
            false,
        )
        .unwrap();

    assert_eq!(outcome, RevealOutcome::Revealed);
    assert_eq!(path(&ws, PaneSide::Left), vp("/C/Pictures/Lisbon"));
    // IMG_2 is not the first row, so a default cursor cannot pass this.
    assert_eq!(
        cursor_name(&ws, PaneSide::Left).as_deref(),
        Some("IMG_2.jpg")
    );
    assert_eq!(back_len(&ws, PaneSide::Left), back + 1);
    assert_eq!(pane_state(&ws, PaneSide::Right), right);
}

#[test]
fn reveal_path_with_missing_leaf_opens_parent_and_reports_the_leaf() {
    let mut ws = workspace(fixture(), "/C/Work");

    let outcome = ws
        .reveal_path(
            PaneSide::Left,
            vp("/C/Pictures/Lisbon"),
            OsStr::new("gone.jpg"),
            false,
        )
        .unwrap();

    assert_eq!(
        outcome,
        RevealOutcome::ParentOnly {
            missing: vp("/C/Pictures/Lisbon/gone.jpg")
        }
    );
    assert_eq!(path(&ws, PaneSide::Left), vp("/C/Pictures/Lisbon"));
}

#[test]
fn reveal_path_hidden_leaf_turns_hidden_files_on() {
    let mut ws = workspace(fixture(), "/C/Work");

    let outcome = ws
        .reveal_path(
            PaneSide::Left,
            vp("/C/Pictures/Lisbon"),
            OsStr::new(".secret.jpg"),
            true,
        )
        .unwrap();

    assert_eq!(outcome, RevealOutcome::Revealed);
    assert_eq!(
        cursor_name(&ws, PaneSide::Left).as_deref(),
        Some(".secret.jpg")
    );
}

#[test]
fn reveal_nearest_probes_a_hidden_item_and_lands_on_it() {
    let mut ws = workspace(fixture(), "/C/Work");

    let outcome = ws
        .reveal_nearest(PaneSide::Left, &vp("/C/Pictures/Lisbon/.secret.jpg"))
        .unwrap();

    assert_eq!(outcome, RevealOutcome::Revealed);
    assert_eq!(path(&ws, PaneSide::Left), vp("/C/Pictures/Lisbon"));
    assert_eq!(
        cursor_name(&ws, PaneSide::Left).as_deref(),
        Some(".secret.jpg")
    );
}

#[test]
fn reveal_nearest_missing_leaf_opens_the_parent_and_reports_the_item() {
    let mut ws = workspace(fixture(), "/C/Work");
    let back = back_len(&ws, PaneSide::Left);

    let outcome = ws
        .reveal_nearest(PaneSide::Left, &vp("/C/Pictures/Lisbon/IMG_9.jpg"))
        .unwrap();

    assert_eq!(
        outcome,
        RevealOutcome::ParentOnly {
            missing: vp("/C/Pictures/Lisbon/IMG_9.jpg")
        }
    );
    assert_eq!(path(&ws, PaneSide::Left), vp("/C/Pictures/Lisbon"));
    assert_eq!(back_len(&ws, PaneSide::Left), back + 1);
}

#[test]
fn reveal_nearest_missing_parent_opens_the_nearest_existing_ancestor() {
    let mut ws = workspace(fixture(), "/C/Work");
    let back = back_len(&ws, PaneSide::Left);

    let outcome = ws
        .reveal_nearest(PaneSide::Left, &vp("/C/Pictures/Porto/Day1/IMG_1.jpg"))
        .unwrap();

    // The first gone folder on the way down is what is reported.
    assert_eq!(
        outcome,
        RevealOutcome::ParentOnly {
            missing: vp("/C/Pictures/Porto")
        }
    );
    assert_eq!(path(&ws, PaneSide::Left), vp("/C/Pictures"));
    assert_eq!(back_len(&ws, PaneSide::Left), back + 1);
}

#[test]
fn reveal_nearest_without_a_mount_is_a_typed_error_and_leaves_panes_untouched() {
    let mut ws = workspace(fixture(), "/C/Work");
    let left = pane_state(&ws, PaneSide::Left);
    let right = pane_state(&ws, PaneSide::Right);

    let error = ws
        .reveal_nearest(PaneSide::Left, &vp("/E/Backup/IMG_1.jpg"))
        .unwrap_err();

    match error {
        CoreError::RevealUnavailable { location, .. } => assert_eq!(location, "/E/Backup"),
        other => panic!("expected RevealUnavailable, got {other:?}"),
    }
    assert_eq!(pane_state(&ws, PaneSide::Left), left);
    assert_eq!(pane_state(&ws, PaneSide::Right), right);
}

#[test]
fn reveal_nearest_with_an_unreadable_folder_is_a_typed_error_and_leaves_panes_untouched() {
    let vfs = fixture();
    let mut ws = workspace(vfs.clone(), "/C/Work");
    let left = pane_state(&ws, PaneSide::Left);
    let right = pane_state(&ws, PaneSide::Right);
    vfs.schedule(
        FaultRule::fail(
            OpKind::Metadata,
            VfsError::Io {
                message: "device not ready".into(),
            },
        )
        .on_path(&vp("/Pictures/Lisbon")),
    );

    let error = ws
        .reveal_nearest(PaneSide::Left, &vp("/C/Pictures/Lisbon/IMG_1.jpg"))
        .unwrap_err();

    match error {
        CoreError::RevealUnavailable { location, reason } => {
            assert_eq!(location, "/C/Pictures/Lisbon");
            assert!(reason.contains("device not ready"), "{reason}");
        }
        other => panic!("expected RevealUnavailable, got {other:?}"),
    }
    assert_eq!(pane_state(&ws, PaneSide::Left), left);
    assert_eq!(pane_state(&ws, PaneSide::Right), right);
}

#[test]
fn reveal_nearest_in_the_folder_already_shown_keeps_marks_and_history() {
    let mut ws = workspace(fixture(), "/C/Pictures/Lisbon");
    let registry = build_registry().unwrap();
    let index = window(&ws, PaneSide::Left)
        .rows
        .iter()
        .position(|row| row.name == "IMG_1.jpg")
        .unwrap();
    handle_command(
        &mut ws,
        &registry,
        quickthorn_api::Command::Execute {
            id: "select.toggle_at".into(),
            args: json!({ "index": index }),
            binding_chord: None,
        },
    )
    .unwrap();
    let marks = marked(&ws, PaneSide::Left);
    assert_eq!(marks, BTreeSet::from(["IMG_1.jpg".to_owned()]));
    let back = back_len(&ws, PaneSide::Left);

    let outcome = ws
        .reveal_nearest(PaneSide::Left, &vp("/C/Pictures/Lisbon/IMG_2.jpg"))
        .unwrap();

    assert_eq!(outcome, RevealOutcome::Revealed);
    assert_eq!(
        cursor_name(&ws, PaneSide::Left).as_deref(),
        Some("IMG_2.jpg")
    );
    assert_eq!(marked(&ws, PaneSide::Left), marks);
    assert_eq!(back_len(&ws, PaneSide::Left), back);
}
