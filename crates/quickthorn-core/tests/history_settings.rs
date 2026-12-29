//! `[history]` retention settings: defaults, validation, dry run and immediate apply.
#![allow(clippy::unwrap_used)]
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use quickthorn_api::{ApiErrorKind, Command, Query};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, SettingsStore, Workspace,
};
use quickthorn_ops::{Engine, Journal};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};

const LEGACY: &str = "version = 1\n";
const DAY: u64 = 86_400;
const KEEP_DAYS: u64 = 7;

fn workspace(store: &SettingsStore) -> Workspace {
    let vfs = Arc::new(FakeVfs::builder().dir("/panes").build());
    let mut mounts = MountTable::new();
    mounts.mount(VPath::parse("/").unwrap(), vfs);
    let panes = VPath::parse("/panes").unwrap();
    let mut ws = Workspace::new(mounts, panes.clone(), panes).unwrap();
    ws.set_settings_store(store.clone());
    ws
}

fn update(ws: &mut Workspace, fields: Value) -> Result<Value, quickthorn_api::ApiError> {
    let command: Command = serde_json::from_value(json!({"UpdateSettings": fields})).unwrap();
    handle_command(ws, &build_registry().unwrap(), command)
        .map(|result| serde_json::to_value(result).unwrap())
}

#[test]
fn legacy_and_partial_history_settings_use_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));

    for (source, expected) in [
        (
            LEGACY.to_owned(),
            json!({"keep_days": 90, "keep_jobs": 1000}),
        ),
        (
            format!("{LEGACY}[history]\nkeep_days = 0\n"),
            json!({"keep_days": 0, "keep_jobs": 1000}),
        ),
        (
            format!("{LEGACY}[history]\nkeep_jobs = 10\n"),
            json!({"keep_days": 90, "keep_jobs": 10}),
        ),
    ] {
        std::fs::write(store.path(), &source).unwrap();
        let mut ws = workspace(&store);
        let snapshot = handle_query(
            Some(&mut ws),
            &build_registry().unwrap(),
            &default_keymap().unwrap(),
            Query::Settings,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(snapshot).unwrap()["Settings"]["history"],
            expected
        );
        assert_eq!(std::fs::read_to_string(store.path()).unwrap(), source);
    }
}

#[test]
fn history_settings_round_trip_and_refuse_invalid_updates() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    let mut ws = workspace(&store);
    let reply = update(
        &mut ws,
        json!({"history_keep_days": 0, "history_keep_jobs": 33}),
    )
    .unwrap();
    assert_eq!(
        reply,
        json!({"HistorySettingsUpdated": {"apply_on_next_open": true}})
    );
    let bytes = std::fs::read(store.path()).unwrap();

    for (change, key, range) in [
        (
            json!({"history_keep_days": 21, "history_keep_jobs": 5}),
            "history.keep_jobs",
            "10..=100000",
        ),
        (
            json!({"history_keep_days": 3651}),
            "history.keep_days",
            "0..=3650",
        ),
    ] {
        let error = update(&mut ws, change).unwrap_err();
        assert_eq!(error.kind, ApiErrorKind::SettingsInvalidChoice);
        assert!(error.reason.contains(key), "{error:?}");
        assert!(error.reason.contains(range), "{error:?}");
        assert_eq!(std::fs::read(store.path()).unwrap(), bytes);
    }

    store.save(&store.load().unwrap()).unwrap();
    let saved: toml::Value =
        toml::from_str(&std::fs::read_to_string(store.path()).unwrap()).unwrap();
    assert_eq!(saved["history"]["keep_days"].as_integer(), Some(0));
    assert_eq!(saved["history"]["keep_jobs"].as_integer(), Some(33));
}

#[test]
fn malformed_or_out_of_range_history_file_fails_loudly() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    for (entry, expected) in [
        ("keep_jobs = 5", "10..=100000"),
        ("keep_days = -1", "0..=3650"),
        ("keep_days = \"seven\"", "keep_days"),
    ] {
        let source = format!("{LEGACY}[history]\n{entry}\n");
        std::fs::write(store.path(), &source).unwrap();
        let error = store.load().unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        assert_eq!(std::fs::read_to_string(store.path()).unwrap(), source);
    }
}

fn seed_history(path: &std::path::Path) -> (u64, u64) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let ages = [1, 2].into_iter().chain([8; 30]);
    let expired = ages.clone().filter(|&age| age >= KEEP_DAYS).count() as u64;
    let total = ages.clone().count() as u64;
    let mut rows = String::from("{\"Version\":3}\n");
    for (index, age) in ages.enumerate() {
        let job = index + 1;
        let submitted = json!({"Submitted": {
            "job": job, "request": {"CreateFile": {
                "path": {"segments": [format!("file-{job}")], "exact": true}
            }},
            "conflict": "Fail", "error": "Continue"
        }});
        let terminal = json!({"Terminal": {
            "job": job, "state": "Completed", "finished_at_unix_secs": now - age * DAY
        }});
        writeln!(rows, "{submitted}\n{terminal}").unwrap();
    }
    std::fs::write(path, rows).unwrap();
    (total, expired)
}

#[test]
fn history_dry_run_counts_before_save_and_save_prunes_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    std::fs::write(store.path(), LEGACY).unwrap();
    let journal_path = dir.path().join("queue.jsonl");
    let (total, expired) = seed_history(&journal_path);

    let mut ws = workspace(&store);
    let engine = Arc::new(
        Engine::open(
            Arc::new(FakeVfs::builder().build()),
            Journal::open(&journal_path).unwrap(),
            ws.job_event_sink(),
        )
        .unwrap(),
    );
    ws.attach_engine(engine.clone());
    let original_journal = std::fs::read(&journal_path).unwrap();
    assert_eq!(engine.queue_summary().history_total, total);

    let preview = update(
        &mut ws,
        json!({"history_keep_days": KEEP_DAYS, "dry_run": true, "theme": "dark"}),
    )
    .unwrap();
    assert_eq!(
        preview,
        json!({"HistorySettingsUpdated": {"removed": expired}})
    );
    assert_eq!(std::fs::read_to_string(store.path()).unwrap(), LEGACY);
    assert_eq!(std::fs::read(&journal_path).unwrap(), original_journal);
    assert_eq!(engine.queue_summary().history_total, total);

    let temp_path = store.path().with_file_name("settings.toml.tmp");
    std::fs::create_dir(&temp_path).unwrap();
    let error = update(&mut ws, json!({"history_keep_days": KEEP_DAYS})).unwrap_err();
    assert_eq!(error.kind, ApiErrorKind::SettingsIo);
    assert_eq!(engine.queue_summary().history_total, total);
    assert_eq!(std::fs::read(&journal_path).unwrap(), original_journal);
    std::fs::remove_dir(&temp_path).unwrap();

    let saved = update(&mut ws, json!({"history_keep_days": KEEP_DAYS})).unwrap();
    assert_eq!(saved, preview);
    assert_eq!(engine.queue_summary().history_total, total - expired);
    let reloaded: toml::Value =
        toml::from_str(&std::fs::read_to_string(store.path()).unwrap()).unwrap();
    assert_eq!(
        reloaded["history"]["keep_days"].as_integer(),
        Some(KEEP_DAYS as i64)
    );
}
