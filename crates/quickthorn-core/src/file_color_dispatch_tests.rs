use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, ApiErrorKind, Command, Query};
use quickthorn_testkit::{FakeVfs, OpKind};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};

use crate::dispatch::{handle_command, handle_query, to_api_event};
use crate::file_colors::{MAX_FILE_BYTES, STORE_FILE_NAME};
use crate::workspace::commands::build_registry;
use crate::{EventSubscription, PaneSide, SettingsStore, TaggedEvent, Workspace};

fn fixture(bytes: &[u8], file_count: usize) -> (tempfile::TempDir, Arc<FakeVfs>, Workspace) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(STORE_FILE_NAME), bytes).unwrap();
    let mut builder = FakeVfs::builder()
        .dir("/left")
        .dir("/right")
        .file("/left/readme.txt", 1);
    for index in 0..file_count {
        builder = builder.file(&format!("/left/{index:04}.zip"), 1);
    }
    let vfs = Arc::new(builder.build());
    let mut mounts = MountTable::new();
    mounts.mount(VPath::parse("/").unwrap(), vfs.clone());
    let workspace = Workspace::new_with_settings(
        mounts,
        VPath::parse("/left").unwrap(),
        VPath::parse("/right").unwrap(),
        Some(SettingsStore::at(dir.path().join("settings.toml"))),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    for side in [PaneSide::Left, PaneSide::Right] {
        let session = workspace.column(side).active().file().unwrap().session();
        while !session.is_complete() {
            assert!(Instant::now() < deadline, "fixture did not settle");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    (dir, vfs, workspace)
}

fn archive_rule() -> Value {
    json!({"id":"archives", "name":"Archives", "color":"orange", "enabled":true, "extensions":["zip"]})
}

fn query(workspace: &mut Workspace, query: Value) -> Value {
    let query: Query = serde_json::from_value(query).expect("query is on the wire");
    let registry = build_registry().unwrap();
    let keymap = crate::keymap::default_keymap().unwrap();
    let result = handle_query(Some(workspace), &registry, &keymap, query).unwrap();
    serde_json::to_value(result).unwrap()
}

fn rules(workspace: &mut Workspace) -> Value {
    query(workspace, json!("FileColorRules"))["FileColorRules"].clone()
}

fn save(
    workspace: &mut Workspace,
    expected: &Value,
    rule: Value,
    dry_run: bool,
    replace_unloadable: bool,
) -> Result<Value, ApiError> {
    let command: Command = serde_json::from_value(json!({"SetFileColorRules":{
        "expected_revision": expected,
        "rules": [rule],
        "dry_run": dry_run,
        "replace_unloadable": replace_unloadable,
    }}))
    .expect("command is on the wire");
    let registry = build_registry().unwrap();
    let result = handle_command(workspace, &registry, command)?;
    Ok(
        serde_json::to_value(result.expect("save response")).unwrap()["FileColorRulesSaved"]
            .clone(),
    )
}

fn next_color_event(events: &EventSubscription, timeout: Duration) -> Option<Value> {
    let deadline = Instant::now() + timeout;
    while let Ok(event) = events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        let event = serde_json::to_value(to_api_event(event)).unwrap();
        if let Some(changed) = event.get("FileColorsChanged") {
            return Some(changed.clone());
        }
    }
    None
}

#[test]
fn dry_run_reports_revision_and_real_save_publishes_new_window_colors() {
    let before = b"version = 1\n";
    let (dir, _, mut workspace) = fixture(before, 1);
    let path = dir.path().join(STORE_FILE_NAME);
    let initial = rules(&mut workspace);
    let events = workspace.subscribe();
    let rule = archive_rule();
    let dry = save(
        &mut workspace,
        &initial["revision"],
        rule.clone(),
        true,
        false,
    )
    .unwrap();
    assert_ne!(dry["revision"], initial["revision"]);
    assert_eq!(dry["stored"], initial);
    assert_eq!(dry["rules"][0]["id"], rule["id"]);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(rules(&mut workspace), initial);
    // The marker follows anything queued by the dry run in the same event bus.
    workspace
        .global_event_sender()
        .send(TaggedEvent::LocationsChanged {
            generation: u64::MAX,
        })
        .unwrap();
    loop {
        let event = events.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(!matches!(event, TaggedEvent::FileColorsChanged { .. }));
        if matches!(
            event,
            TaggedEvent::LocationsChanged {
                generation: u64::MAX
            }
        ) {
            break;
        }
    }

    let saved = save(&mut workspace, &initial["revision"], rule, false, false).unwrap();
    assert_eq!(saved["revision"], dry["revision"]);
    assert_ne!(fs::read(&path).unwrap(), before);
    assert_eq!(rules(&mut workspace)["revision"], saved["revision"]);
    assert_eq!(
        next_color_event(&events, Duration::from_secs(5)),
        Some(json!({"revision": saved["revision"]}))
    );
    let tab = workspace.column(PaneSide::Left).active().id();
    let window = query(
        &mut workspace,
        json!({"ListWindow":{"tab":tab,"offset":0,"len":10}}),
    );
    let rows = window["Window"]["rows"].as_array().unwrap();
    let archive = rows.iter().find(|row| row["name"] == "0000.zip").unwrap();
    assert_eq!(
        archive["file_color"],
        json!({"slot":"orange","rule_id":"archives"})
    );
}

#[test]
fn validation_and_external_revision_conflict_preserve_file_bytes() {
    let before = b"version = 1\n";
    let (dir, _, mut workspace) = fixture(before, 0);
    let path = dir.path().join(STORE_FILE_NAME);
    let current = rules(&mut workspace);
    let mut invalid = archive_rule();
    invalid["min_size"] = json!("2 GiB");
    invalid["max_size"] = json!("1 GiB");
    let error = save(&mut workspace, &current["revision"], invalid, true, false).unwrap_err();
    let kind = serde_json::to_value(error.kind).unwrap();
    let issue = &kind["FileColorRuleInvalid"]["issue"];
    assert_eq!(issue["rule_index"], 1);
    assert_eq!(issue["rule_id"], "archives");
    assert_eq!(issue["field"], "min_size/max_size");
    assert!(issue["message"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(issue["fix"]
        .as_str()
        .unwrap()
        .contains("Make min_size smaller"));
    assert_eq!(fs::read(&path).unwrap(), before);

    let external = b"version = 1\n# another writer\n";
    fs::write(&path, external).unwrap();
    let error = save(
        &mut workspace,
        &current["revision"],
        archive_rule(),
        false,
        false,
    )
    .unwrap_err();
    let kind = serde_json::to_value(error.kind).unwrap();
    let conflict = &kind["FileColorRulesConflict"];
    assert_eq!(conflict["expected"], current["revision"]);
    assert_ne!(conflict["expected"], conflict["actual"]);
    assert!(conflict["actual"].is_string());
    assert_eq!(rules(&mut workspace)["revision"], conflict["actual"]);
    assert_eq!(fs::read(&path).unwrap(), external);
}

#[test]
fn oversized_external_edit_conflicts_before_replacement_confirmation() {
    let before = b"version = 1\n";
    let (dir, _, mut workspace) = fixture(before, 0);
    let path = dir.path().join(STORE_FILE_NAME);
    let initial = rules(&mut workspace);
    assert_eq!(initial["status"], "loaded");

    let mut oversized = before.to_vec();
    oversized.push(b'#');
    oversized.resize(MAX_FILE_BYTES * 2, b'x');
    fs::write(&path, &oversized).unwrap();

    let stale_errors = [false, true].map(|dry_run| {
        let error = save(
            &mut workspace,
            &initial["revision"],
            archive_rule(),
            dry_run,
            false,
        )
        .unwrap_err();
        assert_eq!(fs::read(&path).unwrap(), oversized);
        error.kind
    });
    let current = rules(&mut workspace);
    assert!(current["status"]["load_failed"].is_object());
    assert_ne!(initial["revision"], current["revision"]);
    let conflict = ApiErrorKind::FileColorRulesConflict {
        expected: initial["revision"].as_str().unwrap().into(),
        actual: current["revision"].as_str().unwrap().into(),
    };
    assert_eq!(stale_errors, [conflict.clone(), conflict]);

    for dry_run in [false, true] {
        let error = save(
            &mut workspace,
            &current["revision"],
            archive_rule(),
            dry_run,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind, ApiErrorKind::FileColorRulesReplaceRequired);
        assert_eq!(fs::read(&path).unwrap(), oversized);
    }
}

#[test]
fn broken_store_requires_explicit_replacement() {
    let broken = b"version = [\n";
    let (dir, _, mut workspace) = fixture(broken, 1);
    let path = dir.path().join(STORE_FILE_NAME);
    let initial = rules(&mut workspace);
    assert_eq!(initial["rules"], json!([]));
    assert_eq!(initial["status"]["load_failed"]["path"], json!(path));
    assert!(initial["status"]["load_failed"]["message"].is_string());
    let tab = workspace.column(PaneSide::Left).active().id();
    let window = query(
        &mut workspace,
        json!({"ListWindow":{"tab":tab,"offset":0,"len":10}}),
    );
    let rows = window["Window"]["rows"].as_array().unwrap();
    assert!(rows.iter().any(|row| row["name"] == "0000.zip"));
    assert!(rows.iter().all(|row| row.get("file_color").is_none()));

    let error = save(
        &mut workspace,
        &initial["revision"],
        archive_rule(),
        false,
        false,
    )
    .unwrap_err();
    assert_eq!(
        serde_json::to_value(error.kind).unwrap(),
        "FileColorRulesReplaceRequired"
    );
    assert_eq!(fs::read(&path).unwrap(), broken);
    save(
        &mut workspace,
        &initial["revision"],
        archive_rule(),
        false,
        true,
    )
    .unwrap();
    assert_eq!(rules(&mut workspace)["status"], "loaded");
    assert_ne!(fs::read(&path).unwrap(), broken);
}

#[test]
fn preview_uses_only_the_requested_window_without_changing_stored_rules() {
    let before = b"version = 1\n";
    let file_count = 300;
    let (dir, vfs, mut workspace) = fixture(before, file_count);
    let initial = rules(&mut workspace);
    let tab = workspace.column(PaneSide::Left).active().id();
    let calls = || {
        [
            OpKind::List,
            OpKind::Metadata,
            OpKind::MetadataNoFollow,
            OpKind::Read,
            OpKind::ReadBoundedNoFollow,
        ]
        .map(|op| vfs.call_count(op))
    };
    let prior_calls = calls();
    let offset = 4;
    let result = query(
        &mut workspace,
        json!({"FileColorPreview":{
            "rules":[archive_rule(), {"id":"all", "name":"All", "color":"blue", "names":["*"]}],
            "tab":tab,"offset":offset,"len":file_count + 1,
        }}),
    );
    let preview = &result["FileColorPreview"];
    assert_eq!(preview["issues"], json!([]));
    let rows = preview["window"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 200);
    assert_eq!(rows[0]["name"], format!("{:04}.zip", offset - 1));
    assert!(rows
        .iter()
        .all(|row| row["file_color"] == json!({"slot":"orange","rule_id":"archives"})));

    let mut invalid = archive_rule();
    invalid["min_size"] = json!("nonsense");
    let result = query(
        &mut workspace,
        json!({"FileColorPreview":{
            "rules":[invalid], "tab":tab,"offset":offset,"len":1,
        }}),
    );
    assert!(result["FileColorPreview"]["window"].is_null());
    assert_eq!(result["FileColorPreview"]["issues"][0]["field"], "min_size");
    assert_eq!(calls(), prior_calls);
    assert_eq!(rules(&mut workspace), initial);
    assert_eq!(fs::read(dir.path().join(STORE_FILE_NAME)).unwrap(), before);
}
