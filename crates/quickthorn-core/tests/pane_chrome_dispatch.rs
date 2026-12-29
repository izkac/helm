#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_api::{
    ApiErrorKind, ProviderKind, Query, QueryResult, SortDirection as ApiSortDirection,
    SortKey as ApiSortKey, TabId,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_query, PaneSide, SortDirection, SortKey, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};

fn workspace() -> Workspace {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/alpha")
        .dir("/alpha/deep")
        .dir("/foreground")
        .file("/alpha/deep/private-row.txt", 7)
        .build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(vfs));
    Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace")
}

fn query(
    ws: Option<&mut Workspace>,
    query: Query,
) -> Result<QueryResult, quickthorn_api::ApiError> {
    handle_query(
        ws,
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        query,
    )
}

#[test]
fn dispatch_projects_background_opaque_tab_chrome_without_listing_data() {
    let mut ws = workspace();
    let foreground = ws.column(PaneSide::Left).active().id();
    ws.new_tab(PaneSide::Left).expect("background tab");
    let background = ws.column(PaneSide::Left).active().id();
    ws.navigate(PaneSide::Left, VPath::parse("/alpha/deep").expect("path"))
        .expect("navigate");
    ws.set_sort(SortKey::Size, SortDirection::Desc)
        .expect("sort file fixture");
    ws.quick_filter("*.txt").expect("filter");
    ws.activate_tab_by_id(foreground)
        .expect("activate foreground");
    ws.navigate(PaneSide::Left, VPath::parse("/foreground").expect("path"))
        .expect("navigate foreground");

    let result =
        query(Some(&mut ws), Query::PaneChrome { tab: background }).expect("pane chrome dispatch");
    let chrome = match result {
        QueryResult::PaneChrome(chrome) => chrome,
        other => panic!("expected PaneChrome, got {other:?}"),
    };
    assert_eq!(chrome.path.as_str(), "/alpha/deep");
    assert_eq!(chrome.provider_kind, ProviderKind::Virtual);
    assert_eq!(chrome.provider_label, "Virtual");
    assert_eq!(chrome.sort_key, ApiSortKey::Size);
    assert_eq!(chrome.sort_direction, ApiSortDirection::Desc);
    assert_eq!(chrome.filter.as_deref(), Some("*.txt"));
    assert_eq!(
        chrome
            .breadcrumbs
            .iter()
            .map(|c| (c.label.as_str(), c.target.as_str()))
            .collect::<Vec<_>>(),
        vec![("/", "/"), ("alpha", "/alpha"), ("deep", "/alpha/deep")]
    );
    assert_eq!(ws.column(PaneSide::Left).active().id(), foreground);

    let json = serde_json::to_value(&chrome).expect("serialize");
    assert!(json.get("rows").is_none());
    assert!(json.get("total").is_none());
    assert!(!json.to_string().contains("private-row.txt"));
}

#[test]
fn pane_chrome_dispatch_fails_with_typed_workspace_tab_and_mount_errors() {
    let absent =
        query(None, Query::PaneChrome { tab: TabId::new(1) }).expect_err("absent workspace");
    assert_eq!(absent.kind, ApiErrorKind::NoWorkspace);

    let mut ws = workspace();
    let unknown = query(
        Some(&mut ws),
        Query::PaneChrome {
            tab: TabId::new(999),
        },
    )
    .expect_err("unknown tab");
    assert_eq!(unknown.kind, ApiErrorKind::UnknownTab);

    let tab = ws.column(PaneSide::Left).active().id();
    ws.mounted_provider().unmount(&VPath::root());
    let unmounted = query(Some(&mut ws), Query::PaneChrome { tab }).expect_err("no serving mount");
    assert_eq!(unmounted.kind, ApiErrorKind::Vfs);
    assert_eq!(unmounted.target.as_deref(), Some("/"));
}
