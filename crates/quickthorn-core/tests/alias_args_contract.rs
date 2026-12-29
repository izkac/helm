//! Find alias preview fences are transient command arguments.
#![allow(clippy::expect_used)]
use quickthorn_core::FindStartArgs;
use serde_json::json;

#[test]
fn find_raw_decoder_retains_indexed_alias_expectations() {
    let expectation = json!({"root_index":1,"expectation":{"text":"@logs/","store_revision":"r7",
        "target":{"kind":"local","segments":[{"kind":"text","value":"logs"}]},
        "directory_intent":true,"bare":true}});
    let input =
        json!({"roots":[{"path":"/plain"},{"path":"@logs/"}],"alias_expectations":[expectation]});
    let args: FindStartArgs =
        serde_json::from_value(input.clone()).expect("Find accepts alias fences");
    let encoded = serde_json::to_value(args).expect("encode args");
    assert_eq!(encoded["alias_expectations"], input["alias_expectations"]);
    let legacy: FindStartArgs = serde_json::from_value(json!({})).expect("legacy args");
    assert!(serde_json::to_value(legacy)
        .expect("encode legacy")
        .get("alias_expectations")
        .is_none());
}

#[test]
fn alias_completion_limit_is_bounded_independently_of_search_len() {
    use quickthorn_api::{ApiErrorKind, FolderSearchArgs};
    use quickthorn_core::Workspace;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{MountTable, VPath};
    use std::sync::Arc;

    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(FakeVfs::builder().dir("/left").dir("/right").build()),
    );
    let workspace = Workspace::new(
        mounts,
        VPath::parse("/left").expect("left"),
        VPath::parse("/right").expect("right"),
    )
    .expect("workspace");
    for alias_len in [0, 51, u32::MAX] {
        let error = workspace
            .folder_search(FolderSearchArgs {
                alias_len,
                ..Default::default()
            })
            .expect_err("invalid alias window");
        let error = quickthorn_api::ApiError::from(error);
        assert_eq!(
            error.kind,
            ApiErrorKind::FavoriteLimit {
                field: "alias_window".into(),
                max: 50
            }
        );
    }
    for alias_len in [1, 20, 50] {
        workspace
            .folder_search(FolderSearchArgs {
                alias_len,
                ..Default::default()
            })
            .expect("valid alias window");
    }
}
