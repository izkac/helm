//! Forced-interleaving regressions for listing generation coherence.

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::PaneSide;
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;

use crate::session::{
    arm_view_resolve_interleave, arm_window_snapshot_try_lock_interleave,
    take_window_snapshot_lock_held,
};
use crate::{build_registry, CoreError, Workspace};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid fixture path")
}

fn workspace() -> Workspace {
    let vfs = FakeVfs::builder()
        .dir("/left")
        .dir("/right")
        .file("/left/alpha.txt", 10)
        .file("/left/bravo.txt", 20)
        .file("/left/charlie.txt", 30)
        .build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    let workspace = Workspace::new(mounts, path("/left"), path("/right")).expect("open workspace");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .session()
        .is_complete()
    {
        assert!(Instant::now() < deadline, "left listing never completed");
        std::thread::yield_now();
    }
    workspace
}

fn cursor_name(workspace: &Workspace) -> Option<String> {
    let window = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .query_window(0, u32::MAX);
    window
        .cursor_index
        .and_then(|index| window.rows.get(index as usize))
        .map(|row| row.name.clone())
}

#[test]
fn generation_coherence_window_rows_and_generation_share_one_observation() {
    let workspace = workspace();
    let session = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .session();
    let before = session.query_window(0, u32::MAX);

    arm_window_snapshot_try_lock_interleave();
    let raced = session.query_window(0, u32::MAX);
    assert!(
        take_window_snapshot_lock_held(),
        "window query must still hold the table lock after copying rows"
    );
    session.set_sort(crate::SortKey::Size, crate::SortDirection::Desc);
    let current = session.query_window(0, u32::MAX);

    let before_names: Vec<_> = before.rows.iter().map(|row| row.name.as_str()).collect();
    let current_names: Vec<_> = current.rows.iter().map(|row| row.name.as_str()).collect();
    assert_ne!(
        before_names, current_names,
        "fixture must make the forced sort change row order"
    );
    let coherent_before = raced.generation == before.generation && raced.rows == before.rows;
    let coherent_current = raced.generation == current.generation && raced.rows == current.rows;
    assert!(
        coherent_before || coherent_current,
        "rows and generation must describe one table state"
    );
}

#[test]
fn generation_coherence_cursor_check_and_resolution_share_one_observation() {
    let registry = build_registry().expect("registry builds");
    let mut workspace = workspace();
    let rendered = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .query_window(0, u32::MAX);
    let seed_name = "bravo.txt";
    let seed_index = rendered
        .rows
        .iter()
        .position(|row| row.name == seed_name)
        .expect("seed row is visible") as u64;
    registry
        .dispatch(&mut workspace, "cursor.to", json!({ "index": seed_index }))
        .expect("seed cursor");

    let target_index = rendered
        .rows
        .iter()
        .position(|row| row.name == "alpha.txt")
        .expect("target row is visible") as u64;
    arm_view_resolve_interleave(|session| {
        session.set_sort(crate::SortKey::Size, crate::SortDirection::Desc);
    });
    let error = registry
        .dispatch(
            &mut workspace,
            "cursor.to",
            json!({
                "index": target_index,
                "generation": rendered.generation,
            }),
        )
        .expect_err("a mutation before resolution must invalidate the checked generation");
    let actual = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .session()
        .generation();
    assert_eq!(
        error,
        CoreError::CursorGenerationMismatch {
            expected: rendered.generation,
            actual,
        }
    );
    assert_eq!(
        cursor_name(&workspace).as_deref(),
        Some(seed_name),
        "the forced mismatch must not move the cursor"
    );
}
