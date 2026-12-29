#![allow(clippy::expect_used)]

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

fn cli(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .current_dir(root)
        .env("HOME", root)
        .env("LOCALAPPDATA", root)
        .env("APPDATA", root)
        .env("XDG_DATA_HOME", root)
        .env("XDG_CONFIG_HOME", root)
        .env("QUICKTHORN_QUEUE_DIR", root.join("queue"));
    command
}

fn stdout(command: &mut Command) -> String {
    let output = command.output().expect("run quickthorn-cli");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 stdout")
}

fn stdout_json(command: &mut Command) -> Value {
    serde_json::from_str(&stdout(command)).expect("JSON stdout")
}

fn completed_ids(root: &Path) -> Vec<u64> {
    let list = stdout(cli(root).args(["queue", "list", "--queue", "queue"]));
    let mut ids: Vec<_> = list
        .lines()
        .map(|line| {
            assert!(line.contains("state=Completed "), "{line}");
            line.split_whitespace()
                .next()
                .and_then(|token| token.strip_prefix("job="))
                .expect("listed job id")
                .parse()
                .expect("numeric job id")
        })
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn keep_jobs_preview_preserves_history_and_save_prunes_on_next_queue_open() {
    let fixture = tempfile::tempdir().expect("tempdir");
    let root = fixture.path();
    let journal = root.join("queue/queue.jsonl");
    let keep = 10;
    let copies = keep + 3;
    fs::create_dir(root.join("queue")).expect("queue directory");
    fs::create_dir(root.join("destination")).expect("destination directory");
    for index in 0..copies {
        let name = format!("{index}.txt");
        let bytes = name.as_bytes();
        fs::write(root.join(&name), bytes).expect("source");
        stdout(cli(root).args(["copy", "--queue", "queue", "--wait", &name, "destination"]));
        assert_eq!(
            fs::read(root.join("destination").join(&name)).expect("copied bytes"),
            bytes
        );
    }

    let before = completed_ids(root);
    assert_eq!(before.len(), copies);
    let journal_before = fs::read(&journal).expect("journal before settings changes");
    let field = "history.keep_jobs";
    let old = stdout_json(cli(root).args(["settings", "get", field, "--json"]));
    assert_eq!(old, json!({"field": field, "value": 1_000}));
    let value = keep.to_string();
    let removed = before.len() - keep;
    let preview =
        stdout_json(cli(root).args(["settings", "set", field, &value, "--dry-run", "--json"]));
    assert_eq!(
        preview,
        json!({"field": field, "before": old["value"], "value": keep, "dry_run": true, "removed": removed})
    );
    let text = stdout(cli(root).args(["settings", "set", field, &value, "--dry-run"]));
    assert!(
        text.contains(&format!("would remove {removed} finished jobs")),
        "{text}"
    );
    assert_eq!(
        stdout_json(cli(root).args(["settings", "get", field, "--json"])),
        old
    );
    assert_eq!(
        fs::read(&journal).expect("journal after preview"),
        journal_before
    );

    let saved = stdout_json(cli(root).args(["settings", "set", field, &value, "--json"]));
    assert_eq!(
        saved,
        json!({"field": field, "value": keep, "dry_run": false, "apply_on_next_open": true})
    );
    assert_eq!(
        fs::read(&journal).expect("journal after save"),
        journal_before
    );
    assert_eq!(completed_ids(root), before[removed..]);
    assert_eq!(completed_ids(root), before[removed..]);
}

#[test]
fn keep_days_round_trips_and_invalid_values_leave_settings_unchanged() {
    let fixture = tempfile::tempdir().expect("tempdir");
    let root = fixture.path();
    let field = "history.keep_days";
    assert_eq!(
        stdout(cli(root).args(["settings", "get", field])),
        "history.keep_days=90\n"
    );
    assert_eq!(
        stdout_json(cli(root).args(["settings", "set", field, "0", "--dry-run", "--json"])),
        json!({"field": field, "before": 90, "value": 0, "dry_run": true, "removed": 0})
    );
    let text = stdout(cli(root).args(["settings", "set", field, "0"]));
    assert!(text.contains("set: history.keep_days=0"), "{text}");
    assert!(text.contains("next queue open"), "{text}");
    assert_eq!(
        stdout_json(cli(root).args(["settings", "get", field, "--json"])),
        json!({"field": field, "value": 0})
    );

    for (field, value, range) in [
        ("history.keep_days", "3651", "0..=3650"),
        ("history.keep_jobs", "-1", "10..=100000"),
    ] {
        let failed = cli(root)
            .args(["settings", "set", field, value, "--json"])
            .output()
            .expect("run invalid settings update");
        assert!(!failed.status.success());
        let refusal: Value = serde_json::from_slice(&failed.stderr).expect("JSON refusal");
        assert_eq!(refusal["target"], field);
        assert!(refusal["reason"].as_str().expect("reason").contains(range));
    }
    assert_eq!(
        stdout_json(cli(root).args(["settings", "show", "--json"]))["history"],
        json!({"keep_days": 0, "keep_jobs": 1_000})
    );
}
