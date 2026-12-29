#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_api::{ApiErrorKind, Query, QueryResult, SmbMountAssistanceRequest};
use quickthorn_core::{build_registry, default_keymap, handle_query, Workspace};
use quickthorn_platform::opener::{FakeOpener, SystemOpener};
use quickthorn_platform::smb_mount::plan_smb_mount;
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;

fn workspace() -> Workspace {
    let vfs = FakeVfs::builder().dir("/").build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    Workspace::new(
        mounts,
        VPath::parse("/").expect("left root"),
        VPath::parse("/").expect("right root"),
    )
    .expect("workspace")
}

#[test]
fn query_returns_the_platform_plan_without_requiring_workspace_state() {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let result = handle_query(
        None,
        &registry,
        &keymap,
        Query::SmbMountAssistance(SmbMountAssistanceRequest {
            host: "nas.local".into(),
            share: "Team Files".into(),
        }),
    )
    .expect("pure assistance query");
    let QueryResult::SmbMountAssistance(actual) = result else {
        panic!("expected SMB assistance result");
    };
    let expected = plan_smb_mount("nas.local", "Team Files").expect("platform plan");
    assert_eq!(actual.os, expected.os);
    assert_eq!(actual.url, expected.url);
    assert_eq!(actual.command, expected.command);
}

#[test]
fn invalid_query_endpoint_is_a_typed_error() {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let error = handle_query(
        None,
        &registry,
        &keymap,
        Query::SmbMountAssistance(SmbMountAssistanceRequest {
            host: "user@nas.local".into(),
            share: "Public".into(),
        }),
    )
    .expect_err("host delimiter must be refused");
    assert_eq!(error.kind, ApiErrorKind::InvalidArguments);
    assert!(error.reason.contains("SMB host"));
}

#[test]
fn registered_command_rebuilds_and_opens_only_the_validated_url() {
    let mut ws = workspace();
    let fake = Arc::new(FakeOpener::new());
    ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
    let registry = build_registry().expect("registry");

    let err = registry
        .dispatch(
            &mut ws,
            "locations.open_smb_assist",
            json!({"host": "nas.local", "share": "Team Files"}),
        )
        .expect_err("no matching Location after wait must not report success");
    assert!(matches!(
        err,
        quickthorn_core::CoreError::InvalidArguments { ref id, ref message }
            if id == "locations.open_smb_assist"
                && message.to_ascii_lowercase().contains("did not appear")
    ));

    let expected = plan_smb_mount("nas.local", "Team Files").expect("platform plan");
    assert_eq!(
        fake.mounted_invokes(),
        vec![expected.invoke.clone()],
        "the command must hand the planner argv to invoke_wait"
    );
    assert!(
        fake.opened_urls().is_empty(),
        "must not use the URL handler"
    );
    assert!(fake.opened().is_empty(), "URL must not use the path port");
}

#[test]
fn command_rejects_invalid_or_arbitrary_url_input_before_the_opener() {
    let mut ws = workspace();
    let fake = Arc::new(FakeOpener::new());
    ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
    let registry = build_registry().expect("registry");

    let invalid = registry
        .dispatch(
            &mut ws,
            "locations.open_smb_assist",
            json!({"host": "nas.local", "share": "../Private"}),
        )
        .expect_err("invalid share");
    assert!(matches!(
        invalid,
        quickthorn_core::CoreError::InvalidArguments { ref id, .. }
            if id == "locations.open_smb_assist"
    ));

    let arbitrary = registry
        .dispatch(
            &mut ws,
            "locations.open_smb_assist",
            json!({
                "host": "nas.local",
                "share": "Public",
                "url": "file:///tmp/not-allowed"
            }),
        )
        .expect_err("unknown URL field");
    assert!(matches!(
        arbitrary,
        quickthorn_core::CoreError::InvalidArguments { ref id, .. }
            if id == "locations.open_smb_assist"
    ));
    assert!(fake.opened_urls().is_empty());
}

#[test]
fn url_opener_refusal_maps_to_typed_api_error_without_a_false_open() {
    let mut ws = workspace();
    let fake = Arc::new(FakeOpener::new());
    let plan = plan_smb_mount("nas.local", "Public").expect("plan");
    // The plan's mount target: the smb:// URL, or the UNC path on Windows.
    fake.refuse_url(plan.invoke.last().expect("mount target"));
    ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
    let registry = build_registry().expect("registry");

    let core_error = registry
        .dispatch(
            &mut ws,
            "locations.open_smb_assist",
            json!({"host": "nas.local", "share": "Public"}),
        )
        .expect_err("fake refusal");
    let api_error: quickthorn_api::ApiError = core_error.into();
    assert_eq!(api_error.kind, ApiErrorKind::SystemOpenLaunch);
    assert!(api_error.reason.contains("URL launch refused"));
    assert!(fake.opened_urls().is_empty());
}
