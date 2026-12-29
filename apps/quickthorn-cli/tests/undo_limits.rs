//! `[ops]` undo stack settings through `quickthorn-cli`: preview, save, and the
//! limit a queue's engine receives when it opens.

#![allow(clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

use serde_json::{json, Value};

/// `quickthorn-cli` with every platform data directory inside `home`, so the
/// default settings store and the one-shot commands read the same file.
fn cli(home: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    for key in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "LOCALAPPDATA"] {
        command.env(key, home);
    }
    command.args(args).output().expect("quickthorn-cli runs")
}

fn success(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
}

#[test]
fn ops_settings_preview_then_save_through_settings_set() {
    let home = tempfile::tempdir().expect("home");
    let store = home.path().join("settings.toml");
    let store_arg = store.to_str().expect("utf-8 path");

    let preview = success(cli(
        home.path(),
        &[
            "settings",
            "--store",
            store_arg,
            "set",
            "ops.undo_max_steps",
            "5",
            "--dry-run",
            "--json",
        ],
    ));
    assert_eq!(
        preview,
        json!({"field": "ops.undo_max_steps", "before": 20, "value": 5, "dry_run": true})
    );
    assert!(!store.exists(), "a dry run writes nothing");

    let saved = success(cli(
        home.path(),
        &[
            "settings",
            "--store",
            store_arg,
            "set",
            "ops.undo_backup_max_mb",
            "64",
            "--json",
        ],
    ));
    assert_eq!(saved["value"], 64);
    let shown = success(cli(
        home.path(),
        &["settings", "--store", store_arg, "show", "--json"],
    ));
    assert_eq!(
        shown["ops"],
        json!({"undo_max_steps": 20, "undo_backup_max_mb": 64})
    );

    let refused = cli(
        home.path(),
        &[
            "settings",
            "--store",
            store_arg,
            "set",
            "ops.undo_max_steps",
            "0",
            "--json",
        ],
    );
    assert!(!refused.status.success());
    let error: Value = serde_json::from_slice(&refused.stderr).expect("typed refusal");
    assert_eq!(error["kind"], "SettingsInvalidChoice");
    assert!(error["reason"]
        .as_str()
        .is_some_and(|reason| reason.contains("1..=1000")));
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn a_queue_opens_with_the_saved_undo_step_limit() {
    let home = tempfile::tempdir().expect("home");
    let work = tempfile::tempdir().expect("work");
    let queue = work.path().join("queue");
    std::fs::create_dir(&queue).expect("queue directory");
    let queue_arg = queue.to_str().expect("utf-8 path");
    success(cli(
        home.path(),
        &["settings", "set", "ops.undo_max_steps", "1", "--json"],
    ));

    let first = work.path().join("first");
    let second = work.path().join("second");
    for folder in [&first, &second] {
        let output = cli(
            home.path(),
            &[
                "mkdir",
                folder.to_str().expect("utf-8 path"),
                "--queue",
                queue_arg,
                "--wait",
            ],
        );
        assert!(output.status.success(), "{output:?}");
    }

    let undone = cli(home.path(), &["undo", "--queue", queue_arg]);
    assert!(undone.status.success(), "{undone:?}");
    assert!(!second.exists() && first.exists());

    let evicted = cli(home.path(), &["undo", "--queue", queue_arg]);
    assert!(!evicted.status.success(), "the older step was evicted");
    assert!(
        String::from_utf8_lossy(&evicted.stderr).contains("UndoEmpty")
            || String::from_utf8_lossy(&evicted.stderr).contains("no ready operation"),
        "{evicted:?}"
    );
    assert!(first.exists(), "the evicted step is never undone");
}
