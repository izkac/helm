//! Workspace-level parent exclusion for whole-selection summaries.
//! A stored entry named `..` is content. The real parent entry is the row
//! with `is_parent` set, and it is never part of the selection summary.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{Query, QueryResult, SelectionSummary, TabId};
use quickthorn_core::{build_registry, default_keymap, handle_query, PaneSide, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsName};

fn wait_complete(workspace: &Workspace) {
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
}

fn query_summary(workspace: &mut Workspace, tab: TabId) -> SelectionSummary {
    let result = handle_query(
        Some(workspace),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        Query::SelectionSummary { tab },
    )
    .expect("selection summary query");
    match result {
        QueryResult::SelectionSummary(summary) => summary,
        other => panic!("expected SelectionSummary, got {other:?}"),
    }
}

/// A stored entry literally named `..` is content: select-all marks it and
/// the summary counts its bytes. The flagged parent entry is not marked and
/// adds nothing. The decoy size differs from every other file so a name
/// match cannot hide inside the ordinary total.
#[test]
fn a_stored_dotdot_entry_is_content_and_the_flagged_parent_is_not() {
    let kept = 17_u64;
    let other = 8_u64;
    let stored_dotdot = 999_u64;
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/docs")
        .file("/docs/keep.txt", kept)
        .file("/docs/other.txt", other)
        .file_named("/docs", VfsName::from(".."), stored_dotdot)
        .build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(vfs));
    let mut workspace = Workspace::new(mounts, VPath::parse("/docs").expect("docs"), VPath::root())
        .expect("workspace opens");
    wait_complete(&workspace);
    let tab = workspace.column(PaneSide::Left).active().id();

    workspace.select_all().expect("select all");

    let marked = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .query_window(0, 32);
    assert!(
        marked.has_parent_entry
            && marked
                .rows
                .first()
                .is_some_and(|row| row.is_parent && row.name == ".." && !row.selected),
        "the flagged parent leads the view and is not marked"
    );
    assert!(
        marked
            .rows
            .iter()
            .any(|row| row.name == ".." && !row.is_parent && row.selected),
        "select.all marks the stored entry named .."
    );

    let expected_count = 3_u64;
    let expected_bytes = kept + other + stored_dotdot;
    let summary = query_summary(&mut workspace, tab);
    assert_eq!(summary.selected_count, expected_count);
    assert_eq!(summary.hidden_selected_count, 0);
    assert_eq!(
        summary.known_bytes, expected_bytes,
        "stored .. bytes ({stored_dotdot}) join kept ({kept}) + other ({other}); the flagged parent does not"
    );
    assert_eq!(summary.unknown_size_count, 0);
}
