//! Whole-selection summary contract: counts, bytes, unknown sizes, hidden
//! marks, parent exclusion, and revision-keyed repeat-query work.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiErrorKind, Query, QueryResult, SelectionSummary, TabId};
use quickthorn_core::{
    build_registry, default_keymap, handle_query, summarize_selection_entries, PaneSide,
    SelectionEntryInput, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};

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

fn open_workspace(vfs: FakeVfs) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(vfs));
    let workspace = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace opens");
    wait_complete(&workspace);
    workspace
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

fn assert_bounded_payload(summary: &SelectionSummary) {
    let json = serde_json::to_value(summary).expect("summary serializes");
    let object = json.as_object().expect("summary object");
    assert!(
        object.get("ids").is_none()
            && object.get("names").is_none()
            && object.get("rows").is_none(),
        "summary must not carry selected ids, names, or rows: {object:?}"
    );
    for key in [
        "selected_count",
        "hidden_selected_count",
        "known_bytes",
        "unknown_size_count",
        "revision",
    ] {
        assert!(
            object.contains_key(key),
            "summary missing aggregate field {key}: {object:?}"
        );
    }
}

#[test]
fn large_selection_survives_window_changes_without_exporting_ids() {
    const N: usize = 10_000;
    let sizes: Vec<u64> = (0..N).map(|i| (i as u64) + 1).collect();
    let expected_bytes: u64 = sizes.iter().copied().sum();
    let expected_count = N as u64;

    let mut builder = FakeVfs::builder().dir("/");
    for (i, size) in sizes.iter().enumerate() {
        builder = builder.file(&format!("/f{i:05}.txt"), *size);
    }
    let mut workspace = open_workspace(builder.build());
    let tab = workspace.column(PaneSide::Left).active().id();

    workspace.select_all().expect("select all");

    let first = query_summary(&mut workspace, tab);
    assert_eq!(first.selected_count, expected_count);
    assert_eq!(first.hidden_selected_count, 0);
    assert_eq!(first.known_bytes, expected_bytes);
    assert_eq!(first.unknown_size_count, 0);
    assert_bounded_payload(&first);

    let windows = [
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .query_window(0, 40),
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .query_window(4_980, 40),
        workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .query_window(9_960, 40),
    ];
    for window in &windows {
        assert!(
            (window.rows.len() as u64) < expected_count,
            "window must stay bounded, got {} rows",
            window.rows.len()
        );
    }

    let after_windows = query_summary(&mut workspace, tab);
    assert_eq!(after_windows.selected_count, expected_count);
    assert_eq!(after_windows.known_bytes, expected_bytes);
    assert_eq!(after_windows.unknown_size_count, 0);
    assert_eq!(after_windows.revision, first.revision);
    assert_bounded_payload(&after_windows);
}

#[test]
fn filtered_and_unknown_entries_stay_truthful() {
    let file_keep = 11_u64;
    let file_hidden = 23_u64;
    let file_other = 41_u64;
    let cached_dir_bytes = 4096_u64;
    let vfs = FakeVfs::builder()
        .dir("/")
        .file("/keep.txt", file_keep)
        .file("/hidden.log", file_hidden)
        .file("/other.txt", file_other)
        .dir("/unknown_dir")
        .dir("/empty_known")
        .dir("/sized_dir")
        .build();
    let mut workspace = open_workspace(vfs);
    let tab = workspace.column(PaneSide::Left).active().id();

    workspace.select_all().expect("select all");

    let (ids, _epoch) = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .session()
        .resolve_basenames(&["empty_known", "sized_dir"]);
    let empty_id = ids[0].expect("empty_known id");
    let sized_id = ids[1].expect("sized_dir id");
    let handle = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .session()
        .directory_size_handle();
    handle.apply(empty_id, 0);
    handle.apply(sized_id, cached_dir_bytes);

    workspace.quick_filter("keep").expect("filter hides marks");

    let expected_selected = 6_u64;
    let expected_hidden = expected_selected - 1;
    let expected_bytes = file_keep + file_hidden + file_other + cached_dir_bytes;
    let expected_unknown = 1_u64;

    let summary = query_summary(&mut workspace, tab);
    assert_eq!(summary.selected_count, expected_selected);
    assert_eq!(summary.hidden_selected_count, expected_hidden);
    assert_eq!(summary.known_bytes, expected_bytes);
    assert_eq!(summary.unknown_size_count, expected_unknown);
    assert_bounded_payload(&summary);

    let window = workspace
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .query_window(0, 32);
    let visible_selected = window.rows.iter().filter(|row| row.selected).count() as u64;
    assert_eq!(visible_selected, 1);
    assert!(
        summary.selected_count > visible_selected,
        "summary must include marks outside the filtered window"
    );
}

#[test]
fn repeated_summary_reads_do_not_rescan_an_unchanged_selection() {
    const N: usize = 10_000;
    let mut builder = FakeVfs::builder().dir("/");
    for i in 0..N {
        builder = builder.file(&format!("/f{i:05}.txt"), (i as u64) + 1);
    }
    let mut workspace = open_workspace(builder.build());
    let tab = workspace.column(PaneSide::Left).active().id();
    workspace.select_all().expect("select all");

    let first = query_summary(&mut workspace, tab);
    let after_first = workspace
        .selection_summary_scan_count(tab)
        .expect("scan count");
    assert!(
        after_first > 0,
        "the first summary must visit selected entries once"
    );

    let second = query_summary(&mut workspace, tab);
    let after_second = workspace
        .selection_summary_scan_count(tab)
        .expect("scan count after repeat");
    assert_eq!(second.revision, first.revision);
    assert_eq!(
        after_second, after_first,
        "an unchanged revision must not walk the selected set again"
    );
}

#[test]
fn flagged_parent_identities_are_excluded_from_summaries() {
    let kept_file = 17_u64;
    let other_file = 8_u64;
    let parent_decoy = 999_u64;
    let summary = summarize_selection_entries(
        [
            SelectionEntryInput {
                is_parent: false,
                in_view: true,
                is_dir: false,
                size: kept_file,
                size_known: true,
            },
            SelectionEntryInput {
                is_parent: true,
                in_view: true,
                is_dir: true,
                size: parent_decoy,
                size_known: true,
            },
            SelectionEntryInput {
                is_parent: false,
                in_view: false,
                is_dir: false,
                size: other_file,
                size_known: true,
            },
        ],
        3,
    );
    assert_eq!(summary.selected_count, 2);
    assert_eq!(summary.hidden_selected_count, 1);
    assert_eq!(summary.known_bytes, kept_file + other_file);
    assert_eq!(summary.unknown_size_count, 0);
    assert_eq!(summary.revision, 3);
    assert_bounded_payload(&summary);
}

#[test]
fn unknown_tab_and_missing_workspace_return_typed_refusals() {
    let absent = handle_query(
        None,
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        Query::SelectionSummary { tab: TabId::new(1) },
    )
    .expect_err("absent workspace");
    assert_eq!(absent.kind, ApiErrorKind::NoWorkspace);

    let mut workspace = open_workspace(FakeVfs::builder().dir("/").file("/a.txt", 1).build());
    let unknown = handle_query(
        Some(&mut workspace),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        Query::SelectionSummary {
            tab: TabId::new(999),
        },
    )
    .expect_err("unknown tab");
    assert_eq!(unknown.kind, ApiErrorKind::UnknownTab);
}

#[test]
fn pane_chrome_still_excludes_listing_totals() {
    let mut workspace = open_workspace(
        FakeVfs::builder()
            .dir("/")
            .file("/keep-this-name-out-of-chrome.txt", 4)
            .build(),
    );
    let tab = workspace.column(PaneSide::Left).active().id();
    workspace.select_all().expect("select all");
    let chrome = handle_query(
        Some(&mut workspace),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        Query::PaneChrome { tab },
    )
    .expect("pane chrome");
    let json = serde_json::to_value(&chrome).expect("serialize");
    assert!(json.get("selected_count").is_none());
    assert!(json.get("known_bytes").is_none());
    assert!(!json.to_string().contains("keep-this-name-out-of-chrome"));
}
