use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use quickthorn_api::{Command, Query, QueryResult};
use quickthorn_core::{build_registry, default_keymap, handle_command, handle_query, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};

#[allow(clippy::unwrap_used)] // Shared test helper.
fn workspace(fixture: FakeVfs) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(fixture));
    Workspace::new(
        mounts,
        VPath::parse("/left").unwrap(),
        VPath::parse("/right").unwrap(),
    )
    .unwrap()
}

#[allow(clippy::unwrap_used)] // Shared test helper.
fn execute(ws: &mut Workspace, id: &str, args: Value) -> Result<(), quickthorn_api::ApiError> {
    handle_command(
        ws,
        &build_registry().unwrap(),
        Command::Execute {
            id: id.into(),
            args,
            binding_chord: None,
        },
    )
    .map(|_| ())
}

#[allow(clippy::unwrap_used)] // Shared test helper.
fn compare(ws: &mut Workspace, options: Value) -> Value {
    execute(ws, "sync.start", options).unwrap();
    let deadline = Instant::now() + Duration::from_secs(90);
    let registry = build_registry().unwrap();
    let keymap = default_keymap().unwrap();
    loop {
        let query: Query =
            serde_json::from_value(json!({"SyncWindow":{"offset":0,"len":256}})).unwrap();
        let answer: QueryResult = handle_query(Some(&mut *ws), &registry, &keymap, query).unwrap();
        let answer = serde_json::to_value(answer).unwrap();
        let answer = &answer["SyncWindow"];
        if answer["status"] != "scanning" {
            assert!(answer["rows"].is_array(), "{answer}");
            return answer.clone();
        }
        assert!(Instant::now() < deadline, "sync scan did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn default_scan_exceeds_125000_and_indexes_sparse_matches_before_slicing() {
    let mut fixture = FakeVfs::builder()
        .dir("/left")
        .dir("/right")
        .file("/right/a000000", 1)
        .dir("/right/a125000");
    for index in 0..=125_000 {
        fixture = fixture.file(&format!("/left/a{index:06}"), 1);
    }
    let mut ws = workspace(fixture.build());
    let first = compare(&mut ws, json!({"ignore_date":true}));
    assert_eq!(first["status"], "ready");
    assert_eq!(first["total_rows"], 125_001);
    assert_eq!(first["rows"].as_array().unwrap().len(), 256);
    let registry = build_registry().unwrap();
    let keymap = default_keymap().unwrap();
    let mut read = |show: &str, offset: u64| {
        let query =
            serde_json::from_value(json!({"SyncWindow":{"offset":offset,"len":500,"show":show}}))
                .unwrap();
        let result = handle_query(Some(&mut ws), &registry, &keymap, query).unwrap();
        serde_json::to_value(result).unwrap()["SyncWindow"].clone()
    };
    let tail = read("all", 125_000);
    assert_eq!(tail["rows"][0]["relative_path"], "a125000");
    let different = read("different", 124_999);
    assert_eq!(different["total_rows"], 125_000);
    assert_eq!(different["rows"], tail["rows"]);
    let issues = read("issues", 0);
    assert_eq!(issues["total_rows"], 1);
    assert_eq!(issues["rows"], tail["rows"]);
    assert_eq!(
        issues["counts"],
        json!({"all":125001,"different":125000,"issues":1})
    );
    assert_eq!(read("issues", u64::MAX)["rows"], json!([]));
    assert_eq!(read("all", 0)["rows"].as_array().unwrap().len(), 256);
}

#[test]
fn compare_by_content_names_online_only_files_instead_of_reading_them() {
    let mut ws = workspace(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .file_with_content("/left/cloud.txt", "abc")
            .file_with_content("/right/cloud.txt", "abc")
            .online_only("/right/cloud.txt")
            .build(),
    );
    for (by_content, expected) in [(false, "equal_metadata"), (true, "unreadable")] {
        let answer = compare(
            &mut ws,
            json!({"by_content": by_content, "ignore_date": true}),
        );
        let row = &answer["rows"][0];
        assert_eq!(row["classification"], expected, "{answer}");
        assert_eq!(row.to_string().contains("online only"), by_content, "{row}");
    }
}

#[test]
fn recursive_scan_distinguishes_metadata_from_bytes_and_applies_filter() {
    let mut ws = workspace(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir("/left/nested")
            .dir("/right/nested")
            .file_with_content("/left/nested/same.txt", "abc")
            .file_with_content("/right/nested/same.txt", "xyz")
            .file_with_content("/left/nested/other.bin", "one")
            .file_with_content("/left/conflict.txt", "file")
            .dir("/right/conflict.txt")
            .build(),
    );
    for (by_content, expected) in [(false, "equal_metadata"), (true, "content_differs")] {
        let answer = compare(
            &mut ws,
            json!({"by_content": by_content, "filter": "*.txt", "ignore_date": true}),
        );
        assert_eq!(answer["status"], "ready");
        let rows = answer["rows"].as_array().unwrap();
        let classification = |path| {
            rows.iter()
                .find(|row| row["relative_path"] == path)
                .map(|row| row["classification"].as_str().unwrap())
        };
        assert_eq!(classification("nested/same.txt"), Some(expected));
        assert_eq!(classification("conflict.txt"), Some("type_conflict"));
        assert_eq!(classification("nested/other.bin"), None);
    }
}
