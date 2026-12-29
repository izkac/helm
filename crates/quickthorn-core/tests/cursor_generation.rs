//! Regression coverage for generation-checked `cursor.to`.
//!
//! The fixture deliberately makes name order differ from size order. The same
//! in-range view index therefore names a different file after a completed
//! sort, which is the stale-render alias this contract must refuse.

#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, ApiErrorKind, PaneSide, SortDirection, SortKey, WindowResult};
use quickthorn_core::{build_registry, CoreError, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;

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
        .file("/left/delta.txt", 40)
        .build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    let workspace = Workspace::new(mounts, path("/left"), path("/right")).expect("open workspace");

    let deadline = Instant::now() + Duration::from_secs(5);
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

fn window(workspace: &Workspace) -> WindowResult {
    workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .query_window(0, u32::MAX)
}

fn cursor_name(workspace: &Workspace) -> Option<String> {
    let window = window(workspace);
    window
        .cursor_index
        .and_then(|index| window.rows.get(index as usize))
        .map(|row| row.name.clone())
}

#[test]
fn cursor_to_refuses_a_stale_in_range_generation_without_moving() {
    let registry = build_registry().expect("registry builds");
    let mut workspace = workspace();
    let rendered = window(&workspace);
    let target_name = "alpha.txt";
    let rendered_index = rendered
        .rows
        .iter()
        .position(|row| row.name == target_name)
        .expect("target is rendered") as u64;
    let seed_name = "charlie.txt";
    let seed_index = rendered
        .rows
        .iter()
        .position(|row| row.name == seed_name)
        .expect("seed is rendered") as u64;

    registry
        .dispatch(&mut workspace, "cursor.to", json!({ "index": seed_index }))
        .expect("index-only caller seeds the cursor");
    assert_eq!(cursor_name(&workspace).as_deref(), Some(seed_name));

    workspace
        .apply_sort(SortKey::Size, Some(SortDirection::Desc))
        .expect("completed sort reorders the view");
    let reordered = window(&workspace);
    let reordered_name = &reordered.rows[rendered_index as usize].name;
    assert_ne!(
        reordered_name, target_name,
        "fixture must make the same index name a different row after sorting"
    );
    assert!(
        reordered.generation > rendered.generation,
        "completed sort must advance listing generation"
    );

    let error = registry
        .dispatch(
            &mut workspace,
            "cursor.to",
            json!({
                "index": rendered_index,
                "generation": rendered.generation,
            }),
        )
        .expect_err("stale generation must be refused before index resolution");
    assert_eq!(
        error,
        CoreError::CursorGenerationMismatch {
            expected: rendered.generation,
            actual: reordered.generation,
        }
    );
    assert_eq!(
        cursor_name(&workspace).as_deref(),
        Some(seed_name),
        "refusal must leave the cursor on its previous entry"
    );

    let wire_error = ApiError::from(error);
    assert_eq!(
        wire_error.kind,
        ApiErrorKind::CursorGenerationMismatch {
            expected: rendered.generation,
            actual: reordered.generation,
        }
    );

    registry
        .dispatch(
            &mut workspace,
            "cursor.to",
            json!({
                "index": rendered_index,
                "generation": reordered.generation,
            }),
        )
        .expect("matching generation places the cursor");
    assert_eq!(
        cursor_name(&workspace).as_deref(),
        Some(reordered_name.as_str())
    );

    let omitted_index = reordered
        .rows
        .iter()
        .position(|row| row.name == target_name)
        .expect("target remains visible") as u64;
    registry
        .dispatch(
            &mut workspace,
            "cursor.to",
            json!({ "index": omitted_index }),
        )
        .expect("omitted generation keeps valid index behavior");
    assert_eq!(cursor_name(&workspace).as_deref(), Some(target_name));

    let view_len = reordered.total + u64::from(reordered.has_parent_entry);
    let out_of_range = view_len;
    let error = registry
        .dispatch(
            &mut workspace,
            "cursor.to",
            json!({ "index": out_of_range }),
        )
        .expect_err("omitted generation keeps out-of-range behavior");
    assert!(matches!(
        error,
        CoreError::CursorIndexOutOfRange { index, total }
            if index == out_of_range && total == view_len
    ));
    assert_eq!(cursor_name(&workspace).as_deref(), Some(target_name));
}
