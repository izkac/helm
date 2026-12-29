#![allow(
    clippy::unwrap_used,
    reason = "Test fixtures and their clock must stay usable"
)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{JobState, QueryResult};
use quickthorn_core::{build_registry, handle_command, SettingsStore, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;

#[test]
fn missing_transfer_table_loads_without_rewriting_and_range_errors_name_the_field() {
    let root = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(root.path().join("settings.toml"));
    let original = "version = 1\n# Preserve this comment\n";
    std::fs::write(store.path(), original).unwrap();
    let snapshot = serde_json::to_value(store.load().unwrap().snapshot()).unwrap();
    assert_eq!(
        snapshot["transfer"],
        json!({ "verify": false, "speed_limit": null })
    );
    assert_eq!(std::fs::read_to_string(store.path()).unwrap(), original);

    for speed in [
        -1,
        i64::try_from(quickthorn_ops::MIN_TRANSFER_SPEED_LIMIT - 1).unwrap(),
        i64::try_from(quickthorn_ops::MAX_TRANSFER_SPEED_LIMIT + 1).unwrap(),
    ] {
        std::fs::write(
            store.path(),
            format!("version = 1\n[transfer]\nspeed_limit = {speed}\n"),
        )
        .unwrap();
        let error = store.load().unwrap_err().to_string();
        for expected in ["transfer.speed_limit", "64 KiB/s", "100 GiB/s", "off"] {
            assert!(error.contains(expected), "{error}");
        }
    }
}

struct SteppedClock(Mutex<Instant>);

impl quickthorn_ops::Clock for SteppedClock {
    fn now(&self) -> Instant {
        *self.0.lock().unwrap()
    }

    fn wait_for_transfer(&self, deadline: Instant, _wait: &mut dyn FnMut(Duration)) {
        *self.0.lock().unwrap() = deadline;
    }
}

#[test]
fn settings_save_changes_the_global_limit_on_a_running_transfer() {
    let root = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(root.path().join("settings.toml"));
    let initial_speed = quickthorn_ops::MIN_TRANSFER_SPEED_LIMIT * 16;
    std::fs::write(
        store.path(),
        format!("version = 1\n[transfer]\nspeed_limit = {initial_speed}\n"),
    )
    .unwrap();
    let source = VPath::parse("/source").unwrap();
    let target = VPath::parse("/target").unwrap();
    let payload = vec![b'c'; usize::try_from(initial_speed).unwrap()];
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", payload)
            .build(),
    );
    let (rule, gate) = FaultRule::hang(OpKind::WriteChunk);
    vfs.schedule(rule.on_path(&target));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut workspace =
        Workspace::new_with_settings(mounts, VPath::root(), VPath::root(), Some(store.clone()))
            .unwrap();
    let start = Instant::now();
    let clock = Arc::new(SteppedClock(Mutex::new(start)));
    let engine = Arc::new(
        quickthorn_ops::Engine::new(vfs, workspace.job_event_sink()).with_clock(clock.clone()),
    );
    workspace.attach_engine(engine.clone());
    let id = engine
        .submit(quickthorn_ops::JobSpec::new(
            quickthorn_ops::JobRequest::CopyTo { source, target },
            quickthorn_ops::ConflictPolicy::Fail,
        ))
        .unwrap();
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    let registry = build_registry().unwrap();
    let update = |workspace: &mut Workspace, value| {
        handle_command(
            workspace,
            &registry,
            serde_json::from_value(json!({
                "UpdateSettings": {"transfer": value},
            }))
            .unwrap(),
        )
    };
    let new_speed = initial_speed * 2;
    let before = engine.observation(id).unwrap();
    let changed = update(
        &mut workspace,
        json!({"speed_limit": new_speed, "verify": true}),
    );
    let updated = engine.observation(id).unwrap();
    let saved = std::fs::read_to_string(store.path()).unwrap();
    let invalid = update(&mut workspace, json!({"speed_limit": 0, "verify": false}));
    let after_invalid = std::fs::read_to_string(store.path()).unwrap();
    let after_invalid_limit = engine.observation(id).unwrap().global_speed_limit;
    let step_before_resume = quickthorn_ops::Clock::now(&*clock);
    gate.release();
    assert!(entered, "the running transfer reached its first write");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(before.global_speed_limit, Some(initial_speed));
    assert!(changed.is_ok(), "{changed:?}");
    assert_eq!(updated.global_speed_limit, Some(new_speed));
    assert_eq!(saved, after_invalid);
    assert_eq!(after_invalid_limit, Some(new_speed));
    assert!(invalid.unwrap_err().reason.contains("transfer.speed_limit"));
    assert!(quickthorn_ops::Clock::now(&*clock) > step_before_resume);

    let clear = serde_json::from_value(json!({"UpdateSettings": {
        "transfer": {"speed_limit": null},
    }}))
    .unwrap();
    let (previous, next) = store.preview_update(clear).unwrap();
    assert_eq!(previous.transfer.speed_limit, Some(new_speed));
    assert_eq!(next.transfer.speed_limit, None);
    assert_eq!(std::fs::read_to_string(store.path()).unwrap(), saved);
    let cleared = update(&mut workspace, json!({"speed_limit": null}));
    assert!(cleared.is_ok(), "{cleared:?}");
    let query = quickthorn_core::handle_query(
        Some(&mut workspace),
        &registry,
        &quickthorn_core::default_keymap().unwrap(),
        quickthorn_api::Query::Settings,
    )
    .unwrap();
    let QueryResult::Settings(snapshot) = query else {
        panic!("expected saved settings");
    };
    assert_eq!(
        snapshot.transfer,
        Some(quickthorn_api::TransferSettingsSnapshot {
            verify: true,
            speed_limit: None
        })
    );
}

/// Review 6 (group 6, minor 5): "Verify copies" is a toggle, so the command
/// palette reaches it (`docs/settings-ux.md` rule 9). The palette lists it by
/// name, and running it flips the saved default through the settings store.
#[test]
fn review6_palette_toggle_flips_the_saved_verify_default() {
    let root = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(root.path().join("settings.toml"));
    std::fs::write(store.path(), "version = 1\n").unwrap();
    let vfs = Arc::new(FakeVfs::builder().dir("/a").build());
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let mut workspace =
        Workspace::new_with_settings(mounts, VPath::root(), VPath::root(), Some(store.clone()))
            .unwrap();
    let registry = build_registry().unwrap();
    let keymap = quickthorn_core::default_keymap().unwrap();

    let QueryResult::Commands(found) = quickthorn_core::handle_query(
        Some(&mut workspace),
        &registry,
        &keymap,
        quickthorn_api::Query::Commands {
            query: Some("verify copies".into()),
        },
    )
    .unwrap() else {
        panic!("Commands query answers with commands");
    };
    let toggle = found
        .iter()
        .find(|command| command.id == "transfer.verify_toggle")
        .expect("the palette finds the Verify copies toggle");
    assert!(!toggle.requires_arguments && !toggle.internal);

    for expected in [true, false] {
        handle_command(
            &mut workspace,
            &registry,
            quickthorn_api::Command::Execute {
                binding_chord: None,
                id: "transfer.verify_toggle".into(),
                args: serde_json::Value::Null,
            },
        )
        .unwrap();
        assert_eq!(store.load().unwrap().transfer.verify, expected);
    }
}
