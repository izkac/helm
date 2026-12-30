use std::fs;
use std::path::Path;
use std::sync::Arc;

use quickthorn_api::{ManagedConfigEdit, ManagedRootMode};
use quickthorn_ops::{Engine, Journal};
use quickthorn_platform::trash::FakeTrash;
use quickthorn_vfs::{MountTable, MountedProvider};

use super::*;

fn open_test_engine(queue: &Path) -> Result<Arc<Engine>, ManagedError> {
    let provider = Arc::new(MountedProvider::new(MountTable::platform_local()));
    let journal = Journal::open(queue.join("queue.jsonl"))
        .map_err(|error| ManagedError::Quarantine(error.to_string()))?;
    Engine::open(provider, journal, |_| {})
        .map(Arc::new)
        .map_err(|error| ManagedError::Quarantine(error.to_string()))
}

fn write_expired_folder(
    root: &Path,
    name: &str,
    session: Option<&str>,
    ended: Option<&str>,
) -> PathBuf {
    let folder = root.join(name);
    fs::create_dir(&folder).unwrap();
    #[cfg(windows)]
    let canonical = dunce::canonicalize(&folder).unwrap();
    #[cfg(not(windows))]
    let canonical = folder.canonicalize().unwrap();
    let mut lease = serde_json::json!({
        "schema": "quickthorn.lease/v1",
        "kind": "tmp",
        "producer": "scheduled-test",
        "created": "2000-01-01T00:00:00Z",
        "path": canonical,
    });
    if let Some(session) = session {
        lease["session"] = serde_json::json!(session);
    }
    if let Some(ended) = ended {
        lease["ended"] = serde_json::json!(ended);
    }
    fs::write(
        folder.join(".quickthorn-lease.json"),
        serde_json::to_vec(&lease).unwrap(),
    )
    .unwrap();
    fs::write(folder.join("payload.txt"), format!("payload-{name}")).unwrap();
    quickthorn_testkit::age_folder(&folder).unwrap();
    folder
}

#[test]
fn default_scheduled_run_only_writes_last_report_and_changes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("managed");
    fs::create_dir(&root).unwrap();
    let config_dir = temp.path().join("config");
    let store = ManagedStore::at(&config_dir);
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "scratch".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();
    let closed = write_expired_folder(
        &root,
        "closed-job",
        Some("sess-closed"),
        Some("2000-01-01T01:00:00Z"),
    );
    let open = write_expired_folder(&root, "open-job", Some("sess-open"), None);

    assert!(store.last_report().unwrap().is_none());

    let trash = FakeTrash::new();
    let report = store
        .run_scheduled_with(open_test_engine, &trash, |_| Some(100 * 1024 * 1024 * 1024))
        .unwrap();

    assert_eq!(report.ready_to_quarantine_count, 2);
    assert!(report.ready_to_quarantine_bytes > 0);
    assert_eq!(report.quarantined_count, 0);
    assert_eq!(report.quarantined_bytes, 0);
    assert_eq!(report.purged_count, 0);
    assert_eq!(report.purged_bytes, 0);
    assert!(report.low_free_space.is_empty());

    // Both folders remain untouched on disk.
    assert!(closed.join("payload.txt").is_file());
    assert!(open.join("payload.txt").is_file());
    assert!(!root.join(".quickthorn-quarantine").exists());

    // last-report.json was persisted and matches the returned report.
    assert!(config_dir.join("last-report.json").is_file());
    let loaded = store.last_report().unwrap().expect("last-report.json");
    assert_eq!(loaded, report);
}

#[test]
fn default_overlapping_scheduled_run_refuses_when_lock_is_held() {
    let temp = tempfile::tempdir().unwrap();
    let config_dir = temp.path().join("config");
    fs::create_dir_all(&config_dir).unwrap();
    let lock_path = config_dir.join("run-scheduled.lock");
    let lock = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    lock.try_lock().unwrap();

    let store = ManagedStore::at(&config_dir);
    let trash = FakeTrash::new();
    let err = store
        .run_scheduled_with(open_test_engine, &trash, |_| None)
        .unwrap_err();
    assert!(
        matches!(err, ManagedError::ScheduledRunInProgress),
        "expected ScheduledRunInProgress, got: {err:?}"
    );
    assert!(
        !config_dir.join("last-report.json").exists(),
        "overlapping run must not write last-report.json"
    );
}

#[test]
fn opt_in_auto_quarantine_moves_only_closed_sessions_and_reports_open_sessions() {
    let temp = tempfile::tempdir().unwrap();
    let auto_root = temp.path().join("auto-root");
    let default_root = temp.path().join("default-root");
    fs::create_dir(&auto_root).unwrap();
    fs::create_dir(&default_root).unwrap();
    let config_dir = temp.path().join("config");
    let store = ManagedStore::at(&config_dir);

    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "auto".into(),
                mode: ManagedRootMode::Observe,
                path: Some(auto_root.display().to_string()),
            },
            false,
        )
        .unwrap();
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "observe".into(),
                mode: ManagedRootMode::Observe,
                path: Some(default_root.display().to_string()),
            },
            false,
        )
        .unwrap();
    store
        .edit_config_with_schedule(
            ManagedConfigEdit::Set {
                setting: "root.auto.auto_quarantine".into(),
                value: "true".into(),
            },
            false,
            true,
        )
        .unwrap();

    let closed = write_expired_folder(
        &auto_root,
        "closed-expired",
        Some("sess-1"),
        Some("2000-01-01T02:00:00Z"),
    );
    let open = write_expired_folder(&auto_root, "open-expired", Some("sess-2"), None);
    let pinned = write_expired_folder(
        &auto_root,
        "closed-pinned",
        Some("sess-3"),
        Some("2000-01-01T02:00:00Z"),
    );
    fs::write(pinned.join(".keep"), b"keep").unwrap();
    let default_closed = write_expired_folder(
        &default_root,
        "default-closed",
        Some("sess-4"),
        Some("2000-01-01T02:00:00Z"),
    );

    let trash = FakeTrash::new();
    let report = store
        .run_scheduled_with(open_test_engine, &trash, |_| Some(50 * 1024 * 1024 * 1024))
        .unwrap();

    // Only the closed, unpinned expired folder in the opted-in root was quarantined.
    assert_eq!(report.quarantined_count, 1, "{report:#?}");
    assert!(report.quarantined_bytes > 0);
    assert!(
        !closed.exists(),
        "closed expired folder must be moved to quarantine"
    );
    assert!(
        open.join("payload.txt").is_file(),
        "open session must stay untouched"
    );
    assert!(
        pinned.join("payload.txt").is_file(),
        "pinned folder must stay untouched"
    );
    assert!(
        default_closed.join("payload.txt").is_file(),
        "root without auto_quarantine must stay untouched"
    );
    assert!(auto_root.join(".quickthorn-quarantine").is_dir());

    // Open session skipped is explicitly recorded as still open.
    assert_eq!(report.open_sessions_skipped.len(), 1, "{report:#?}");
    assert_eq!(report.open_sessions_skipped[0].root, "auto");
    assert_eq!(
        report.open_sessions_skipped[0].session.as_deref(),
        Some("sess-2")
    );
    assert!(
        report.open_sessions_skipped[0]
            .reason
            .to_lowercase()
            .contains("still open"),
        "expected 'still open' reason, got: {}",
        report.open_sessions_skipped[0].reason
    );

    // Remaining ready-to-quarantine count = open-expired + default-closed = 2.
    assert_eq!(report.ready_to_quarantine_count, 2, "{report:#?}");
}

#[test]
fn opt_in_auto_purge_deletes_only_quarantine_older_than_quarantine_days() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("managed");
    fs::create_dir(&root).unwrap();
    let config_dir = temp.path().join("config");
    let store = ManagedStore::at(&config_dir);

    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "scratch".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();

    // Setting auto_purge without quarantine_days must be rejected even when Check daily is installed.
    let err = store
        .edit_config_with_schedule(
            ManagedConfigEdit::Set {
                setting: "root.scratch.auto_purge".into(),
                value: "true".into(),
            },
            false,
            true,
        )
        .unwrap_err();
    assert!(err.to_string().contains("quarantine_days"), "{err}");

    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "root.scratch.quarantine_days".into(),
                value: "7".into(),
            },
            false,
        )
        .unwrap();
    store
        .edit_config_with_schedule(
            ManagedConfigEdit::Set {
                setting: "root.scratch.auto_quarantine".into(),
                value: "true".into(),
            },
            false,
            true,
        )
        .unwrap();

    // Seed one aged quarantine entry (10 days old > quarantine_days = 7) and one fresh
    // quarantine entry (today < 7 days) using the real quarantine store layout.
    let old_time = chrono::DateTime::parse_from_rfc3339("2000-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let fresh_time = now();
    let seed_quarantine = |time: chrono::DateTime<chrono::Utc>, name: &str| {
        let location = quarantine_store::Location::open(&root, time).unwrap();
        let original = root.join(name);
        let (destination, _, receipt, _) = location.next_paths(&original).unwrap();
        fs::create_dir(&destination).unwrap();
        let payload = format!("quarantined-{name}");
        fs::write(destination.join("data.txt"), payload.as_bytes()).unwrap();
        quarantine_store::write_new_json(
            &receipt,
            &quarantine_store::Receipt {
                schema: "quickthorn.quarantine/v1".into(),
                root: "scratch".into(),
                plan_id: "a".repeat(64),
                original,
                destination: destination.clone(),
                staging: None,
                identity: plan_file::plan_identity(
                    &quarantine_store::plain_identity(&destination).unwrap(),
                ),
                quarantined_at: time.to_rfc3339(),
                bytes: payload.len() as u64,
            },
        )
        .unwrap();
        (destination, receipt)
    };
    let (old_dest, old_receipt_path) = seed_quarantine(old_time, "old-q");
    let (fresh_dest, fresh_receipt_path) = seed_quarantine(fresh_time, "fresh-q");
    let trash = FakeTrash::new();

    // With auto_purge still off, nothing is purged.
    let no_purge = store
        .run_scheduled_with(open_test_engine, &trash, |_| Some(50 * 1024 * 1024 * 1024))
        .unwrap();
    assert_eq!(no_purge.purged_count, 0);
    assert!(old_receipt_path.is_file());
    assert!(old_dest.is_dir());
    assert!(fresh_receipt_path.is_file());
    assert!(fresh_dest.is_dir());

    // Now opt in to auto_purge: only the aged quarantined folder is purged.
    store
        .edit_config_with_schedule(
            ManagedConfigEdit::Set {
                setting: "root.scratch.auto_purge".into(),
                value: "true".into(),
            },
            false,
            true,
        )
        .unwrap();
    let purged = store
        .run_scheduled_with(open_test_engine, &trash, |_| Some(50 * 1024 * 1024 * 1024))
        .unwrap();
    assert_eq!(purged.purged_count, 1, "{purged:#?}");
    assert!(purged.purged_bytes > 0);
    assert!(
        !old_receipt_path.exists(),
        "expired quarantine receipt must be removed"
    );
    assert!(
        !old_dest.exists(),
        "expired quarantine folder must be deleted"
    );
    assert!(
        fresh_receipt_path.is_file(),
        "fresh quarantine receipt must remain"
    );
    assert!(fresh_dest.is_dir(), "fresh quarantine folder must remain");
}

#[test]
fn opt_in_low_free_space_threshold_warns_only_when_below_limit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("managed");
    fs::create_dir(&root).unwrap();
    let config_dir = temp.path().join("config");
    let store = ManagedStore::at(&config_dir);

    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "scratch".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();

    // Zero threshold is rejected.
    assert!(store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "root.scratch.low_free_space_bytes".into(),
                value: "0".into(),
            },
            false,
        )
        .is_err());

    // Human-readable unit 10G parses as 10 GiB.
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "root.scratch.low_free_space_bytes".into(),
                value: "10G".into(),
            },
            false,
        )
        .unwrap();

    let ten_gib = 10u64 * 1024 * 1024 * 1024;
    let four_gib = 4u64 * 1024 * 1024 * 1024;
    let twenty_gib = 20u64 * 1024 * 1024 * 1024;

    let trash = FakeTrash::new();
    let low = store
        .run_scheduled_with(open_test_engine, &trash, |_| Some(four_gib))
        .unwrap();
    assert_eq!(low.low_free_space.len(), 1, "{low:#?}");
    assert_eq!(low.low_free_space[0].root, "scratch");
    assert_eq!(low.low_free_space[0].free_bytes, four_gib);
    assert_eq!(low.low_free_space[0].threshold_bytes, ten_gib);

    let ok = store
        .run_scheduled_with(open_test_engine, &trash, |_| Some(twenty_gib))
        .unwrap();
    assert!(ok.low_free_space.is_empty(), "{ok:#?}");
}

#[test]
fn last_report_query_dispatches_and_returns_written_report() {
    use quickthorn_api::{Query, QueryResult};

    let temp = tempfile::tempdir().unwrap();
    let config_dir = temp.path().join("config");
    let root = temp.path().join("managed");
    fs::create_dir(&root).unwrap();
    let store = ManagedStore::at(&config_dir);
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "scratch".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();
    write_expired_folder(&root, "job-a", Some("s1"), Some("2000-01-01T01:00:00Z"));

    let left = quickthorn_vfs::VPath::from_os_path(temp.path()).unwrap();
    let right = left.clone();
    let mut ws =
        crate::Workspace::new(quickthorn_vfs::MountTable::platform_local(), left, right).unwrap();
    ws.set_managed_store(store.clone());
    let reg = crate::command::Registry::new();
    let km = crate::Keymap::default();

    let empty = crate::handle_query(Some(&mut ws), &reg, &km, Query::ManagedLastReport).unwrap();
    assert_eq!(empty, QueryResult::ManagedLastReport(None));

    let trash = FakeTrash::new();
    let written = store
        .run_scheduled_with(open_test_engine, &trash, |_| Some(1024 * 1024 * 1024))
        .unwrap();

    let loaded = crate::handle_query(Some(&mut ws), &reg, &km, Query::ManagedLastReport).unwrap();
    assert_eq!(loaded, QueryResult::ManagedLastReport(Some(written)));
}

#[test]
fn settings_descriptions_and_snapshot_expose_schedule_and_automatic_options_with_consequences() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("managed");
    fs::create_dir(&root).unwrap();
    let store = ManagedStore::at(temp.path().join("config"));
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "scratch".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();

    let snapshot = store.settings_snapshot(None).unwrap();
    for (id, expected_label, needs_risk_note) in [
        ("schedule.daily", "Check daily", true),
        (
            "root.<id>.auto_quarantine",
            "Set aside expired folders automatically",
            true,
        ),
        (
            "root.<id>.auto_purge",
            "Delete set-aside folders after N days",
            true,
        ),
        (
            "root.<id>.low_free_space_bytes",
            "Low free space warning",
            false,
        ),
    ] {
        let desc = snapshot
            .descriptions
            .iter()
            .find(|item| item.id == id)
            .unwrap_or_else(|| panic!("missing description record for {id}"));
        assert_eq!(desc.label, expected_label);
        assert!(!desc.description.trim().is_empty());
        assert!(
            !desc.synonyms.is_empty(),
            "missing search synonyms for {id}"
        );
        if needs_risk_note {
            assert!(
                desc.risk_note
                    .as_deref()
                    .is_some_and(|note| !note.trim().is_empty()),
                "consequence sentence (risk_note) required for {id}"
            );
        }
    }

    for (key, expected_default) in [
        ("root.scratch.auto_quarantine", serde_json::json!(false)),
        ("root.scratch.auto_purge", serde_json::json!(false)),
        ("root.scratch.low_free_space_bytes", serde_json::Value::Null),
    ] {
        let entry = snapshot
            .values
            .iter()
            .find(|item| item.key == key)
            .unwrap_or_else(|| panic!("missing setting value {key}"));
        assert_eq!(entry.value, expected_default);
        assert_eq!(entry.default_value, Some(expected_default));
    }
}

#[test]
fn settings_auto_options_refused_without_schedule_and_dry_run_includes_consequence() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("managed");
    fs::create_dir(&root).unwrap();
    let store = ManagedStore::at(temp.path().join("config"));
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "scratch".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "root.scratch.quarantine_days".into(),
                value: "7".into(),
            },
            false,
        )
        .unwrap();

    // Without Check daily installed, enabling auto_quarantine or auto_purge is refused
    // for both dry-run and real saves.
    for setting in ["root.scratch.auto_quarantine", "root.scratch.auto_purge"] {
        for dry_run in [true, false] {
            let err = store
                .edit_config_with_schedule(
                    ManagedConfigEdit::Set {
                        setting: setting.into(),
                        value: "true".into(),
                    },
                    dry_run,
                    false,
                )
                .unwrap_err();
            assert!(
                err.to_string().contains("Check daily"),
                "expected Check daily gate for {setting} (dry_run={dry_run}), got: {err}"
            );
        }
    }

    // With Check daily installed, dry-run preview includes the consequence sentence.
    let preview_q = store
        .edit_config_with_schedule(
            ManagedConfigEdit::Set {
                setting: "root.scratch.auto_quarantine".into(),
                value: "true".into(),
            },
            true,
            true,
        )
        .unwrap();
    assert!(preview_q.dry_run);
    assert!(
        preview_q
            .consequence
            .as_deref()
            .is_some_and(|text| text.contains("scratch") && text.contains("closed sessions")),
        "dry-run preview must carry consequence sentence: {preview_q:#?}"
    );

    let preview_p = store
        .edit_config_with_schedule(
            ManagedConfigEdit::Set {
                setting: "root.scratch.auto_purge".into(),
                value: "true".into(),
            },
            true,
            true,
        )
        .unwrap();
    assert!(
        preview_p
            .consequence
            .as_deref()
            .is_some_and(|text| text.contains("scratch") && text.contains("7 days")),
        "dry-run preview for auto_purge must carry consequence + days: {preview_p:#?}"
    );

    // Save with schedule installed, then verify disabling still works even if schedule is removed.
    store
        .edit_config_with_schedule(
            ManagedConfigEdit::Set {
                setting: "root.scratch.auto_quarantine".into(),
                value: "true".into(),
            },
            false,
            true,
        )
        .unwrap();
    let disabled = store
        .edit_config_with_schedule(
            ManagedConfigEdit::Set {
                setting: "root.scratch.auto_quarantine".into(),
                value: "false".into(),
            },
            false,
            false,
        )
        .unwrap();
    assert!(disabled.consequence.is_none());

    // Deterministic check through TaskScheduler::status() (FakeSchedulerWriter) for both states.
    let writer = quickthorn_platform::scheduler::FakeSchedulerWriter::new();
    let scheduler = quickthorn_platform::scheduler::WindowsTaskScheduler::with_writer(
        writer.clone(),
        temp.path().to_path_buf(),
    );
    writer.set_next_command_exit(
        "schtasks",
        1,
        "",
        "ERROR: The system cannot find the file specified.",
    );
    let refused_via_scheduler = store
        .edit_config_with_scheduler(
            ManagedConfigEdit::Set {
                setting: "root.scratch.auto_quarantine".into(),
                value: "true".into(),
            },
            false,
            &scheduler,
        )
        .unwrap_err();
    assert!(
        refused_via_scheduler.to_string().contains("Check daily"),
        "{refused_via_scheduler}"
    );

    writer.set_next_command_exit("schtasks", 0, "TaskName: QuickthornManagedFoldersCheck", "");
    let allowed_via_scheduler = store
        .edit_config_with_scheduler(
            ManagedConfigEdit::Set {
                setting: "root.scratch.auto_quarantine".into(),
                value: "true".into(),
            },
            true,
            &scheduler,
        )
        .unwrap();
    assert!(allowed_via_scheduler.consequence.is_some());
}
