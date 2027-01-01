#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::Arc;

use quickthorn_api::{
    ManagedConfigEdit, ManagedFolderCommand, ManagedLeaseState, ManagedReportQuery,
    ManagedRootMode, ManagedVerdict, Query, QueryResult,
};
use quickthorn_core::managed::{ActionResult, ManagedStore};
use quickthorn_core::{build_registry, default_keymap, handle_query, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsProvider};
use serde_json::json;

fn write_toml(dir: &Path, portable: &str, local: &str) {
    fs::write(dir.join("managed.toml"), portable).expect("write managed.toml");
    fs::write(dir.join("managed.local.toml"), local).expect("write managed.local.toml");
}

fn canonical_display(path: &Path) -> String {
    #[cfg(windows)]
    let p = dunce::canonicalize(path).expect("canonicalize");
    #[cfg(not(windows))]
    let p = fs::canonicalize(path).expect("canonicalize");
    p.display().to_string()
}

#[test]
fn t1_1_unified_root_config_and_auto_prune_schema() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let unified_root = tmp.path().join("unified");
    let legacy_root = tmp.path().join("legacy");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&unified_root).unwrap();
    fs::create_dir_all(&legacy_root).unwrap();

    let portable = r#"
version = 1

[sessions]
root = "main"
caches = "main"
scratch = "main"
auto_env = true

[[root]]
id = "main"
mode = "allocate"
kinds = ["all"]
layout = "by-kind"
auto_quarantine = true
auto_purge = false

[[root]]
id = "legacy"
mode = "observe"
kind = "tmp"

[[kind]]
id = "tmp"
retain_days = 2
auto_quarantine = true
auto_purge = false
"#;
    let local = format!(
        "version = 1\n[paths]\nmain = {}\nlegacy = {}\n",
        toml::Value::String(unified_root.display().to_string()),
        toml::Value::String(legacy_root.display().to_string()),
    );
    write_toml(&cfg_dir, portable, &local);

    let store = ManagedStore::at(&cfg_dir);
    let view = store.config().expect("unified v1 config should validate");
    let encoded = serde_json::to_value(&view.effective).expect("serialize effective config");
    assert_eq!(encoded["sessions"]["autoEnv"], json!(true));

    let roots = encoded["roots"].as_array().expect("roots array");
    let main = roots.iter().find(|r| r["id"] == "main").expect("main root");
    assert_eq!(main["layout"], json!("by-kind"));
    assert_eq!(main["kinds"], json!(["all"]));
    assert_eq!(main["autoQuarantine"], json!(true));
    assert_eq!(main["autoPurge"], json!(false));

    let legacy = roots
        .iter()
        .find(|r| r["id"] == "legacy")
        .expect("legacy root");
    assert_eq!(legacy["layout"], json!("flat"));
    assert_eq!(legacy["kind"], json!("tmp"));

    // Editable via ManagedConfigEdit::Set
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "sessions.auto_env".into(),
                value: "false".into(),
            },
            false,
        )
        .expect("set sessions.auto_env");
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "kind.scratch.auto_quarantine".into(),
                value: "true".into(),
            },
            false,
        )
        .expect("set kind.scratch.auto_quarantine");
    let updated = serde_json::to_value(&store.config().unwrap().effective).unwrap();
    assert_eq!(updated["sessions"]["autoEnv"], json!(false));

    // Cache cannot opt into auto_quarantine
    let cache_err = store.edit_config(
        ManagedConfigEdit::Set {
            setting: "kind.cache.auto_quarantine".into(),
            value: "true".into(),
        },
        true,
    );
    assert!(
        cache_err.is_err(),
        "cache has no age-based expiry and must refuse auto_quarantine"
    );
}

#[test]
fn t1_2_by_kind_root_inventory_allocation_and_plan() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let unified = tmp.path().join("unified");
    let subset = tmp.path().join("subset");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&unified).unwrap();
    fs::create_dir_all(&subset).unwrap();

    let portable = r#"
version = 1

[policy]
never_touch = ["keep-me-*"]

[[root]]
id = "unified"
mode = "allocate"
kinds = ["all"]
layout = "by-kind"

[[root]]
id = "subset"
mode = "allocate"
kinds = ["tmp", "cache"]
layout = "by-kind"
"#;
    let local = format!(
        "version = 1\n[paths]\nunified = {}\nsubset = {}\n",
        toml::Value::String(unified.display().to_string()),
        toml::Value::String(subset.display().to_string()),
    );
    write_toml(&cfg_dir, portable, &local);
    let store = ManagedStore::at(&cfg_dir);

    // Allocate a tmp folder inside unified -> placed in <unified>/tmp/<folder>
    let created = store
        .command(
            ManagedFolderCommand::New {
                kind: "tmp".into(),
                why: "build temp".into(),
                root: Some("unified".into()),
                name: Some("build-temp".into()),
            },
            false,
        )
        .expect("allocate tmp in unified by-kind root");
    let ActionResult::Folder(folder) = created else {
        panic!("expected folder result");
    };
    let created_path = std::path::PathBuf::from(&folder.path);
    assert_eq!(
        created_path.parent().and_then(|p| p.file_name()),
        Some(std::ffi::OsStr::new("tmp")),
        "expected folder under tmp/ bucket, got {}",
        folder.path
    );
    assert_eq!(folder.state, ManagedLeaseState::Bound);

    // Subset root accepts tmp, refuses evidence
    let refused = store.command(
        ManagedFolderCommand::New {
            kind: "evidence".into(),
            why: "test screenshots".into(),
            root: Some("subset".into()),
            name: None,
        },
        false,
    );
    assert!(
        refused.is_err(),
        "subset root with kinds=[tmp, cache] must refuse allocating evidence"
    );

    // Create an expired bound tmp folder and a never_touch expired tmp folder inside unified/tmp
    let expired_dir = unified.join("tmp").join("old-tmp");
    let protected_dir = unified.join("tmp").join("keep-me-tmp");
    fs::create_dir_all(&expired_dir).unwrap();
    fs::create_dir_all(&protected_dir).unwrap();
    fs::write(expired_dir.join("a.txt"), b"hello").unwrap();
    fs::write(protected_dir.join("b.txt"), b"keep").unwrap();

    for dir in [&expired_dir, &protected_dir] {
        let canon = canonical_display(dir);
        let lease = json!({
            "schema": "quickthorn.lease/v1",
            "kind": "tmp",
            "producer": "test",
            "created": "2020-01-01T00:00:00Z",
            "retainUntil": "2020-01-02T00:00:00Z",
            "path": canon,
        });
        fs::write(
            dir.join(".quickthorn-lease.json"),
            serde_json::to_vec(&lease).unwrap(),
        )
        .unwrap();
    }

    // Report discovers folders inside per-kind buckets
    let report = store
        .report(ManagedReportQuery {
            root: Some("unified".into()),
        })
        .expect("report unified root");
    assert_eq!(report.roots.len(), 1);
    let paths: Vec<_> = report.roots[0]
        .folders
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    assert!(
        paths.iter().any(|p| p.ends_with("old-tmp")),
        "expected old-tmp in report, got {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p.ends_with("keep-me-tmp")),
        "expected keep-me-tmp in report, got {paths:?}"
    );

    // Pin/unpin works on by-kind child folders
    store
        .command(
            ManagedFolderCommand::Pin {
                path: expired_dir.display().to_string(),
            },
            false,
        )
        .expect("pin by-kind child");
    let pinned_plan = store.plan(Some("unified"), None).expect("plan pinned");
    let pinned_row = pinned_plan
        .folders
        .iter()
        .find(|f| f.path.ends_with("old-tmp"))
        .expect("old-tmp in plan");
    assert_eq!(
        pinned_row.verdict,
        ManagedVerdict::Keep,
        "pinned folder in by-kind root must be kept"
    );

    store
        .command(
            ManagedFolderCommand::Unpin {
                path: expired_dir.display().to_string(),
            },
            false,
        )
        .expect("unpin by-kind child");
    quickthorn_testkit::age_folder(&expired_dir).unwrap();
    let plan = store.plan(Some("unified"), None).expect("plan unpinned");
    let expired_row = plan
        .folders
        .iter()
        .find(|f| f.path.ends_with("old-tmp"))
        .expect("old-tmp in plan");
    assert_eq!(
        expired_row.verdict,
        ManagedVerdict::Quarantine,
        "expired unpinned folder in by-kind root should be eligible for Quarantine, reasons: {:?}",
        expired_row.reasons
    );
    let protected_row = plan
        .folders
        .iter()
        .find(|f| f.path.ends_with("keep-me-tmp"))
        .expect("keep-me-tmp in plan");
    assert_eq!(
        protected_row.verdict,
        ManagedVerdict::Keep,
        "never_touch folder in by-kind root must be kept"
    );
}

#[test]
fn t1_3_settings_view_and_describe_cover_unified_root_and_auto_prune() {
    let descriptions = quickthorn_core::managed::settings();
    let ids: Vec<&str> = descriptions.iter().map(|d| d.id).collect();
    for required in [
        "sessions.auto_env",
        "root.<id>.kinds",
        "root.<id>.layout",
        "root.<id>.auto_quarantine",
        "root.<id>.auto_purge",
        "kind.auto_quarantine",
        "kind.auto_purge",
    ] {
        assert!(
            ids.contains(&required),
            "missing description {required:?} in {ids:?}"
        );
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let root_dir = tmp.path().join("managed");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&root_dir).unwrap();

    let vfs = Arc::new(FakeVfs::builder().dir("/").build());
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
    );
    let mut workspace = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    workspace.set_managed_store(ManagedStore::at(&cfg_dir));

    let edit: ManagedConfigEdit = serde_json::from_value(json!({
        "action": "add-location",
        "draft": {
            "id": "main",
            "mode": "allocate",
            "path": root_dir.display().to_string(),
            "kinds": ["all"],
            "layout": "by-kind",
            "autoQuarantine": true
        }
    }))
    .expect("deserialize unified ManagedLocationDraft");

    let dry = ManagedStore::at(&cfg_dir)
        .edit_config(edit.clone(), true)
        .expect("dry-run add unified location");
    assert!(dry.dry_run);
    assert!(!cfg_dir.join("managed.toml").exists());

    ManagedStore::at(&cfg_dir)
        .edit_config(edit, false)
        .expect("save unified location");

    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let QueryResult::ManagedSettings(snapshot) = handle_query(
        Some(&mut workspace),
        &registry,
        &keymap,
        Query::ManagedSettings,
    )
    .expect("query managed settings") else {
        panic!("expected ManagedSettings");
    };

    let keys: Vec<&str> = snapshot.values.iter().map(|v| v.key.as_str()).collect();
    for expected in [
        "sessions.auto_env",
        "root.main.kinds",
        "root.main.layout",
        "root.main.auto_quarantine",
        "root.main.auto_purge",
        "kind.tmp.auto_quarantine",
        "kind.tmp.auto_purge",
    ] {
        assert!(
            keys.contains(&expected),
            "missing setting value {expected:?} in {keys:?}"
        );
    }
    let desc_ids: Vec<&str> = snapshot
        .descriptions
        .iter()
        .map(|d| d.id.as_str())
        .collect();
    assert!(desc_ids.contains(&"sessions.auto_env"));
    assert!(desc_ids.contains(&"root.<id>.kinds"));
    assert!(desc_ids.contains(&"kind.auto_quarantine"));
}

#[test]
fn t1_4_unified_defaults_and_auto_prune_precedence() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let unified = tmp.path().join("unified");
    let custom = tmp.path().join("custom");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&unified).unwrap();
    fs::create_dir_all(&custom).unwrap();

    let store = ManagedStore::at(&cfg_dir);
    // Creating a unified allocate root auto-defaults unset sessions.root/caches/scratch
    let add_unified: ManagedConfigEdit = serde_json::from_value(json!({
        "action": "add-location",
        "draft": {
            "id": "main",
            "mode": "allocate",
            "path": unified.display().to_string(),
            "kinds": ["all"]
        }
    }))
    .expect("parse add unified draft");
    store.edit_config(add_unified, false).expect("add unified");

    let config = store.config().expect("load config").effective;
    assert_eq!(config.sessions.root.as_deref(), Some("main"));
    assert_eq!(config.sessions.caches.as_deref(), Some("main"));
    assert_eq!(config.sessions.scratch.as_deref(), Some("main"));

    // Default auto-prune is off for everything
    let main_root = config.roots.iter().find(|r| r.id == "main").unwrap();
    assert!(!config.auto_prune(Some(main_root), "tmp").auto_quarantine);
    assert!(!config.auto_prune(Some(main_root), "tmp").auto_purge);

    // Enabling kind.tmp.auto_quarantine enables it for main_root (which has no override)
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "kind.tmp.auto_quarantine".into(),
                value: "true".into(),
            },
            false,
        )
        .unwrap();
    let config = store.config().unwrap().effective;
    let main_root = config.roots.iter().find(|r| r.id == "main").unwrap();
    assert!(config.auto_prune(Some(main_root), "tmp").auto_quarantine);
    assert!(
        !config
            .auto_prune(Some(main_root), "scratch")
            .auto_quarantine
    );
    assert!(!config.auto_prune(Some(main_root), "cache").auto_quarantine);

    // Root override beats kind default: explicitly disable auto_quarantine on main
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "root.main.auto_quarantine".into(),
                value: "false".into(),
            },
            false,
        )
        .unwrap();
    let config = store.config().unwrap().effective;
    let main_root = config.roots.iter().find(|r| r.id == "main").unwrap();
    assert!(!config.auto_prune(Some(main_root), "tmp").auto_quarantine);

    // Legacy single-kind flat root keeps working identically
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "legacy".into(),
                mode: ManagedRootMode::Observe,
                path: Some(custom.display().to_string()),
            },
            false,
        )
        .unwrap();
    let config = store.config().unwrap().effective;
    let legacy = config.roots.iter().find(|r| r.id == "legacy").unwrap();
    assert_eq!(legacy.layout, quickthorn_api::ManagedRootLayout::Flat);
}

#[test]
fn narrowing_kinds_preserves_persisted_by_kind_layout() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let unified = tmp.path().join("unified");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&unified).unwrap();

    let store = ManagedStore::at(&cfg_dir);
    let add_unified: ManagedConfigEdit = serde_json::from_value(json!({
        "action": "add-location",
        "draft": {
            "id": "main",
            "mode": "allocate",
            "path": unified.display().to_string(),
            "kinds": ["all"]
        }
    }))
    .unwrap();
    store.edit_config(add_unified, false).unwrap();

    // Allocate a folder inside main/tmp/
    let created = store
        .command(
            ManagedFolderCommand::New {
                kind: "tmp".into(),
                why: "stays visible".into(),
                root: Some("main".into()),
                name: Some("stays-visible".into()),
            },
            false,
        )
        .unwrap();
    let ActionResult::Folder(folder) = created else {
        panic!("expected folder");
    };

    // Unset sessions.caches/scratch first so narrowing kinds to ["tmp"] is valid
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "sessions.caches".into(),
                value: "unset".into(),
            },
            false,
        )
        .unwrap();
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "sessions.scratch".into(),
                value: "unset".into(),
            },
            false,
        )
        .unwrap();
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "root.main.kinds".into(),
                value: r#"["tmp"]"#.into(),
            },
            false,
        )
        .unwrap();

    let config = store.config().unwrap().effective;
    assert_eq!(
        config.roots[0].layout,
        quickthorn_api::ManagedRootLayout::ByKind
    );
    let report = store
        .report(ManagedReportQuery {
            root: Some("main".into()),
        })
        .unwrap();
    assert!(
        report.roots[0]
            .folders
            .iter()
            .any(|row| row.path == folder.path),
        "existing folder in tmp/ must stay visible after narrowing kinds"
    );
}

#[test]
fn session_location_rejects_root_that_forbids_its_kind() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let subset = tmp.path().join("subset");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&subset).unwrap();

    let store = ManagedStore::at(&cfg_dir);
    let add_subset: ManagedConfigEdit = serde_json::from_value(json!({
        "action": "add-location",
        "draft": {
            "id": "subset",
            "mode": "allocate",
            "path": subset.display().to_string(),
            "kinds": ["tmp", "cache"]
        }
    }))
    .unwrap();
    store.edit_config(add_subset, false).unwrap();

    let err = store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "sessions.scratch".into(),
                value: "subset".into(),
            },
            false,
        )
        .expect_err("sessions.scratch must refuse a root limited to tmp and cache");
    assert!(
        err.to_string().contains("scratch"),
        "expected scratch mismatch error, got: {err}"
    );
}

#[test]
fn t2_1_auto_configure_tools_wires_sessions_and_all_bundled_profiles() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let unified = tmp.path().join("unified");
    let repo = tmp.path().join("rust-repo");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&unified).unwrap();
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();

    let store = ManagedStore::at(&cfg_dir);
    let edit: ManagedConfigEdit = serde_json::from_value(json!({
        "action": "add-location",
        "draft": {
            "id": "main",
            "mode": "allocate",
            "path": unified.display().to_string(),
            "kinds": ["all"],
            "autoConfigureTools": true
        }
    }))
    .expect("deserialize draft with autoConfigureTools");
    store
        .edit_config(edit, false)
        .expect("add unified root with auto_configure_tools");

    let config = store.config().unwrap().effective;
    assert_eq!(config.sessions.root.as_deref(), Some("main"));
    assert_eq!(config.sessions.caches.as_deref(), Some("main"));
    assert_eq!(config.sessions.scratch.as_deref(), Some("main"));
    assert!(config.sessions.auto_env, "auto_env should default true");

    for bundled in [
        "cargo",
        "sccache",
        "go",
        "gradle",
        "npm",
        "pnpm",
        "pip",
        "uv",
        "jest",
        "vitest",
        "playwright",
    ] {
        assert!(
            config.profiles.iter().any(|p| p == bundled),
            "expected bundled profile {bundled:?} in {:?}",
            config.profiles
        );
    }

    let env_result = store
        .command(
            ManagedFolderCommand::Env {
                shell: quickthorn_api::ManagedSessionShell::Json,
                repo: Some(repo.display().to_string()),
                producer: Some("test-2-1".into()),
                pid: None,
            },
            false,
        )
        .expect("managed env immediately after auto-configure");
    let ActionResult::Session { output, .. } = env_result else {
        panic!("expected Session result");
    };
    let cargo_target = output
        .env
        .get("CARGO_TARGET_DIR")
        .expect("CARGO_TARGET_DIR emitted");
    assert!(
        cargo_target.contains("cache"),
        "expected CARGO_TARGET_DIR inside cache bucket, got {cargo_target}"
    );
    assert!(output.env.contains_key("TMP"));
    assert!(output.env.contains_key("TEMP"));
    assert!(output.env.contains_key("TMPDIR"));
    assert!(output.path.contains("tmp"));
}

#[test]
fn t2_2_quickthorn_terminal_and_command_dock_inject_auto_env_and_close_session() {
    use quickthorn_api::CmdlineSubmitOutcome;
    use quickthorn_platform::shell::{
        FakeShellRun, FakeShellRunner, OutputChunk, OutputStream, ShellRunner,
    };
    use quickthorn_platform::terminal::{FakeTerminal, TerminalLauncher};
    use quickthorn_vfs::LocalProvider;
    use std::time::{Duration, Instant};

    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let unified = tmp.path().join("unified");
    let repo = tmp.path().join("my-rust-app");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&unified).unwrap();
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();

    let store = ManagedStore::at(&cfg_dir);
    let edit: ManagedConfigEdit = serde_json::from_value(json!({
        "action": "add-location",
        "draft": {
            "id": "main",
            "mode": "allocate",
            "path": unified.display().to_string(),
            "kinds": ["all"],
            "autoConfigureTools": true
        }
    }))
    .expect("draft");
    store.edit_config(edit, false).unwrap();

    let provider = Arc::new(LocalProvider::new(tmp.path().to_path_buf()));
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>,
    );
    let repo_vp = VPath::parse("/my-rust-app").unwrap();
    let mut workspace = Workspace::new(mounts, repo_vp.clone(), repo_vp).expect("workspace");
    workspace.set_managed_store(store.clone());

    let fake_terminal = Arc::new(FakeTerminal::new());
    workspace.set_terminal_launcher(Arc::clone(&fake_terminal) as Arc<dyn TerminalLauncher>);
    let fake_shell = Arc::new(FakeShellRunner::new([FakeShellRun::Output {
        chunks: vec![OutputChunk {
            stream: OutputStream::Stdout,
            bytes: b"ok\n".to_vec(),
        }],
        exit_code: 0,
    }]));
    workspace.set_shell_runner(Arc::clone(&fake_shell) as Arc<dyn ShellRunner>);

    // 1. shell.open_terminal injects managed session env
    workspace.open_terminal().expect("open_terminal");
    let term_envs = fake_terminal.launched_envs();
    assert_eq!(term_envs.len(), 1, "expected 1 terminal launch with env");
    let term_env = &term_envs[0];
    assert!(
        term_env.contains_key("CARGO_TARGET_DIR"),
        "expected CARGO_TARGET_DIR in terminal env: {term_env:?}"
    );
    let session_dir = term_env
        .get("QUICKTHORN_SESSION_DIR")
        .expect("QUICKTHORN_SESSION_DIR in terminal env");
    assert!(
        std::path::Path::new(session_dir)
            .join(".quickthorn-lease.json")
            .is_file(),
        "terminal session lease must exist on disk"
    );

    // 2. Command Dock injects managed session env and closes session on exit
    let (outcome, rx) = workspace
        .submit_cmdline_with_output(
            quickthorn_core::PaneSide::Left,
            "cargo --version".into(),
            true,
        )
        .expect("submit cmdline");
    assert!(matches!(outcome, CmdlineSubmitOutcome::RunStarted { .. }));
    while rx.recv_timeout(Duration::from_secs(5)).is_ok() {}

    // Poll until the session lease has `ended` recorded on disk
    let shell_envs = fake_shell.request_envs();
    assert_eq!(shell_envs.len(), 1, "expected 1 command dock run with env");
    let cmd_env = &shell_envs[0];
    assert!(
        cmd_env.contains_key("CARGO_TARGET_DIR"),
        "expected CARGO_TARGET_DIR in command dock env: {cmd_env:?}"
    );
    let cmd_session_dir = cmd_env
        .get("QUICKTHORN_SESSION_DIR")
        .expect("QUICKTHORN_SESSION_DIR in command dock env");
    let lease_file = std::path::Path::new(cmd_session_dir).join(".quickthorn-lease.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    let ended = loop {
        let raw = fs::read_to_string(&lease_file).unwrap_or_default();
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) {
            if parsed.get("ended").and_then(|v| v.as_str()).is_some() {
                break true;
            }
        }
        if Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        ended,
        "Command Dock must record session close (`ended`) on exit in {}",
        lease_file.display()
    );
}

#[test]
fn auto_env_error_is_surfaced_instead_of_silently_launching() {
    use quickthorn_platform::shell::{FakeShellRun, FakeShellRunner, ShellRunner};
    use quickthorn_platform::terminal::{FakeTerminal, TerminalLauncher};
    use quickthorn_vfs::LocalProvider;

    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let unified = tmp.path().join("unified");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&unified).unwrap();
    fs::create_dir_all(&repo).unwrap();

    // Corrupt managed.toml while explicit managed store is configured
    fs::write(cfg_dir.join("managed.toml"), "version = 99\n").unwrap();

    let provider = Arc::new(LocalProvider::new(tmp.path().to_path_buf()));
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>,
    );
    let repo_vp = VPath::parse("/repo").unwrap();
    let mut workspace = Workspace::new(mounts, repo_vp.clone(), repo_vp).expect("workspace");
    workspace.set_managed_store(ManagedStore::at(&cfg_dir));

    let fake_terminal = Arc::new(FakeTerminal::new());
    workspace.set_terminal_launcher(Arc::clone(&fake_terminal) as Arc<dyn TerminalLauncher>);
    let fake_shell = Arc::new(FakeShellRunner::new([FakeShellRun::Output {
        chunks: Vec::new(),
        exit_code: 0,
    }]));
    workspace.set_shell_runner(Arc::clone(&fake_shell) as Arc<dyn ShellRunner>);

    assert!(
        workspace.open_terminal().is_err(),
        "open_terminal must surface managed config/session errors"
    );
    assert!(
        fake_terminal.launched().is_empty(),
        "terminal must not spawn when auto-env fails"
    );
    assert!(
        workspace
            .submit_cmdline_with_output(quickthorn_core::PaneSide::Left, "echo hi".into(), true)
            .is_err(),
        "Command Dock must surface managed config/session errors"
    );
    assert!(
        fake_shell.requests().is_empty(),
        "shell must not spawn when auto-env fails"
    );
}

#[test]
fn t2_4_shell_hook_install_idempotent_remove_byte_exact_and_dry_run() {
    use quickthorn_api::{ManagedShellHookAction, ManagedShellHookShell};

    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    fs::create_dir_all(&cfg_dir).unwrap();
    let store = ManagedStore::at(&cfg_dir);

    for (shell, original) in [
        (
            ManagedShellHookShell::Pwsh,
            b"# my profile\r\nSet-PSReadLineOption -EditMode Vi\r\n".as_slice(),
        ),
        (
            ManagedShellHookShell::Bash,
            b"export EDITOR=nvim\n".as_slice(),
        ),
        (
            ManagedShellHookShell::Zsh,
            b"setopt HIST_IGNORE_DUPS".as_slice(),
        ),
        (ManagedShellHookShell::Fish, b"".as_slice()),
    ] {
        let profile = tmp.path().join(format!("profile-{shell:?}.rc"));
        fs::write(&profile, original).unwrap();

        // Dry-run install writes nothing and prints snippet
        let dry = store
            .shell_hook(shell, ManagedShellHookAction::Install, Some(&profile), true)
            .expect("dry-run install");
        assert!(dry.dry_run);
        assert!(dry.snippet.contains("# >>> quickthorn managed folders >>>"));
        assert!(dry.snippet.contains("# <<< quickthorn managed folders <<<"));
        assert_eq!(fs::read(&profile).unwrap(), original);
        assert!(
            dry.advisory_only_tools.iter().any(|t| t.id == "jest"),
            "advisory_only_tools should list jest: {:?}",
            dry.advisory_only_tools
        );
        assert!(
            dry.advisory_only_tools.iter().any(|t| t.id == "vitest"),
            "advisory_only_tools should list vitest: {:?}",
            dry.advisory_only_tools
        );

        // Install once
        let first = store
            .shell_hook(
                shell,
                ManagedShellHookAction::Install,
                Some(&profile),
                false,
            )
            .expect("install");
        assert!(first.installed);
        assert!(first.changed);
        let after_first = fs::read(&profile).unwrap();

        // Install twice is idempotent
        let second = store
            .shell_hook(
                shell,
                ManagedShellHookAction::Install,
                Some(&profile),
                false,
            )
            .expect("re-install");
        assert!(second.installed);
        assert!(!second.changed);
        assert_eq!(fs::read(&profile).unwrap(), after_first);

        // Remove leaves original byte-identical
        let removed = store
            .shell_hook(shell, ManagedShellHookAction::Remove, Some(&profile), false)
            .expect("remove");
        assert!(!removed.installed);
        assert!(removed.changed);
        assert_eq!(
            fs::read(&profile).unwrap(),
            original,
            "profile must be byte-identical after install+remove for {shell:?}"
        );
    }
}

#[test]
fn t3_2_discovery_scan_finds_profile_and_scratch_skips_protected_and_cancels() {
    use quickthorn_api::{ManagedIntakeAction, ManagedScanRequest};
    use std::sync::atomic::AtomicBool;

    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let workspace_dir = tmp.path().join("projects");
    let unified = workspace_dir.join("managed-root");
    let rust_repo = workspace_dir.join("rust-app");
    let pw_repo = workspace_dir.join("web-app");
    let protected_repo = workspace_dir.join("protected-app");
    let scratch_dir = workspace_dir.join("scratch");
    let linked_outside = tmp.path().join("outside-secret");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&unified).unwrap();
    fs::create_dir_all(rust_repo.join("target").join("debug")).unwrap();
    fs::write(rust_repo.join("Cargo.toml"), "[package]\nname = \"a\"\n").unwrap();
    fs::write(
        rust_repo.join("target").join("debug").join("bin"),
        vec![1u8; 2048],
    )
    .unwrap();

    fs::create_dir_all(pw_repo.join("playwright-report")).unwrap();
    fs::write(pw_repo.join("playwright.config.ts"), "export default {};\n").unwrap();
    fs::write(
        pw_repo.join("playwright-report").join("index.html"),
        vec![2u8; 512],
    )
    .unwrap();

    // Already inside managed root — must be skipped!
    fs::create_dir_all(unified.join("nested-repo").join("target")).unwrap();
    fs::write(
        unified.join("nested-repo").join("Cargo.toml"),
        "[package]\n",
    )
    .unwrap();

    // Protected by policy.never_touch
    fs::create_dir_all(protected_repo.join("coverage")).unwrap();
    fs::write(
        protected_repo.join("jest.config.js"),
        "module.exports = {};\n",
    )
    .unwrap();
    fs::write(protected_repo.join("coverage").join("lcov.info"), b"SF:a\n").unwrap();

    // Standalone opt-in scratch directory
    fs::create_dir_all(&scratch_dir).unwrap();
    fs::write(scratch_dir.join("notes.txt"), b"scratch").unwrap();

    // Directory link pointing outside — must never be followed
    fs::create_dir_all(linked_outside.join("target")).unwrap();
    fs::write(linked_outside.join("Cargo.toml"), "[package]\n").unwrap();
    quickthorn_platform::dir_link::create_dir_link(
        &workspace_dir.join("ext-link"),
        &linked_outside,
    )
    .expect("create link");

    let store = ManagedStore::at(&cfg_dir);
    let add_unified: ManagedConfigEdit = serde_json::from_value(json!({
        "action": "add-location",
        "draft": {
            "id": "main",
            "mode": "allocate",
            "path": unified.display().to_string(),
            "kinds": ["all"]
        }
    }))
    .unwrap();
    store.edit_config(add_unified, false).unwrap();
    store
        .edit_never_touch(
            quickthorn_core::managed::NeverTouchEdit::Add {
                pattern: "coverage".into(),
                local: false,
            },
            false,
        )
        .unwrap();

    let cancel = AtomicBool::new(false);
    let report = store
        .scan(
            &ManagedScanRequest {
                roots: vec![workspace_dir.display().to_string()],
                include_scratch: false,
                max_depth: None,
                max_entries: None,
                target_root: None,
            },
            &cancel,
        )
        .expect("scan");

    assert!(!report.incomplete);
    assert!(report.skipped_managed_roots >= 1);
    assert!(report.skipped_protected >= 1);
    assert_eq!(report.candidates.len(), 2, "got {:?}", report.candidates);

    let cargo_cand = report
        .candidates
        .iter()
        .find(|c| c.tool.as_deref() == Some("cargo"))
        .expect("cargo candidate");
    assert_eq!(cargo_cand.kind, "cache");
    assert_eq!(cargo_cand.bytes, Some(2048));
    assert_eq!(
        cargo_cand.recommended_action,
        ManagedIntakeAction::MoveAndLink
    );

    let pw_cand = report
        .candidates
        .iter()
        .find(|c| c.tool.as_deref() == Some("playwright"))
        .expect("playwright candidate");
    assert_eq!(pw_cand.kind, "evidence");
    assert_eq!(pw_cand.bytes, Some(512));
    assert_eq!(pw_cand.recommended_action, ManagedIntakeAction::Move);

    // With include_scratch: true, standalone scratch/ is also discovered
    let with_scratch = store
        .scan(
            &ManagedScanRequest {
                roots: vec![workspace_dir.display().to_string()],
                include_scratch: true,
                max_depth: None,
                max_entries: None,
                target_root: None,
            },
            &cancel,
        )
        .expect("scan with scratch");
    assert!(with_scratch
        .candidates
        .iter()
        .any(|c| c.kind == "scratch" && c.path.ends_with("scratch")));

    // Pre-cancelled scan stops promptly and marks incomplete
    let cancelled = AtomicBool::new(true);
    let partial = store
        .scan(
            &ManagedScanRequest {
                roots: vec![workspace_dir.display().to_string()],
                include_scratch: false,
                max_depth: None,
                max_entries: None,
                target_root: None,
            },
            &cancelled,
        )
        .expect("cancelled scan");
    assert!(partial.incomplete);
}

// Undo needs file identities that macOS does not give yet.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn t3_3_intake_plan_move_move_and_link_watch_in_place_and_undo() {
    use quickthorn_api::{
        ManagedIntakeAction, ManagedIntakeChoice, ManagedIntakeItemStatus, ManagedReportQuery,
    };
    use quickthorn_ops::Engine;
    use quickthorn_vfs::{MountTable, MountedProvider, VfsProvider};
    use std::sync::Arc;

    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let unified = tmp.path().join("unified");
    let rust_repo = tmp.path().join("rust-app");
    let pw_repo = tmp.path().join("web-app");
    let watch_dir = tmp.path().join("big-cache");
    let queue_dir = tmp.path().join("ops-queue");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&unified).unwrap();
    fs::create_dir_all(rust_repo.join("target")).unwrap();
    fs::write(rust_repo.join("Cargo.toml"), "[package]\n").unwrap();
    fs::write(
        rust_repo.join("target").join("build.bin"),
        b"compiled-bytes",
    )
    .unwrap();
    fs::create_dir_all(pw_repo.join("playwright-report")).unwrap();
    fs::write(
        pw_repo.join("playwright-report").join("index.html"),
        b"<html>ok</html>",
    )
    .unwrap();
    fs::create_dir_all(&watch_dir).unwrap();
    fs::write(watch_dir.join("item.dat"), b"keep-in-place").unwrap();

    let store = ManagedStore::at(&cfg_dir);
    let add_unified: ManagedConfigEdit = serde_json::from_value(json!({
        "action": "add-location",
        "draft": {
            "id": "main",
            "mode": "allocate",
            "path": unified.display().to_string(),
            "kinds": ["all"]
        }
    }))
    .unwrap();
    store.edit_config(add_unified, false).unwrap();

    let pw_path = pw_repo.join("playwright-report");
    let target_path = rust_repo.join("target");

    let plan = store
        .build_intake_plan(vec![
            ManagedIntakeChoice {
                path: pw_path.display().to_string(),
                kind: "evidence".into(),
                tool: Some("playwright".into()),
                target_root: Some("main".into()),
                action: ManagedIntakeAction::Move,
            },
            ManagedIntakeChoice {
                path: target_path.display().to_string(),
                kind: "cache".into(),
                tool: Some("cargo".into()),
                target_root: Some("main".into()),
                action: ManagedIntakeAction::MoveAndLink,
            },
            ManagedIntakeChoice {
                path: watch_dir.display().to_string(),
                kind: "cache".into(),
                tool: None,
                target_root: None,
                action: ManagedIntakeAction::WatchInPlace,
            },
        ])
        .expect("build plan");
    assert!(plan.integrity.is_some());

    // Tampered digest is refused
    let mut tampered = plan.clone();
    tampered.items[0].action = ManagedIntakeAction::Skip;
    let provider: Arc<dyn VfsProvider + Send + Sync> =
        Arc::new(MountedProvider::new(MountTable::platform_local()));
    fs::create_dir_all(&queue_dir).unwrap();
    let journal =
        quickthorn_ops::Journal::open(queue_dir.join("journal.jsonl")).expect("open journal");
    let identity = quickthorn_ops::ProviderIdentity::new(
        provider
            .stable_undo_identity()
            .expect("local platform mounts provide stable undo identity"),
    );
    let engine = Arc::new(
        Engine::open_with_provider_identity(Arc::clone(&provider), identity, journal, |_| {})
            .expect("open engine"),
    );
    assert!(store
        .intake_in_workspace(tampered, Arc::clone(&engine), false)
        .is_err());

    // Dry run validates without touching disk or config
    let dry = store
        .intake_in_workspace(plan.clone(), Arc::clone(&engine), true)
        .expect("dry run");
    assert!(dry.dry_run);
    assert!(pw_path.exists());
    assert!(!quickthorn_platform::dir_link::is_dir_link(&target_path).unwrap());

    // Execute confirmed plan
    let report = store
        .intake_in_workspace(plan, Arc::clone(&engine), false)
        .expect("execute intake");
    assert!(!report.dry_run);
    assert!(report.job.is_some());

    let moved = &report.items[0];
    assert_eq!(moved.status, ManagedIntakeItemStatus::Moved);
    assert!(!pw_path.exists(), "playwright-report moved out of repo");
    let moved_dest = std::path::PathBuf::from(moved.destination.as_ref().unwrap());
    assert!(moved_dest.join(".quickthorn-lease.json").is_file());
    assert!(moved_dest.join("index.html").is_file());

    let linked = &report.items[1];
    assert_eq!(linked.status, ManagedIntakeItemStatus::MovedAndLinked);
    assert!(
        quickthorn_platform::dir_link::is_dir_link(&target_path).unwrap(),
        "repo/target must now be a directory link"
    );
    assert_eq!(
        fs::read(target_path.join("build.bin")).expect("read through link"),
        b"compiled-bytes"
    );
    let linked_dest = std::path::PathBuf::from(linked.destination.as_ref().unwrap());
    assert!(linked_dest.join(".quickthorn-lease.json").is_file());

    let watched = &report.items[2];
    assert_eq!(watched.status, ManagedIntakeItemStatus::WatchedInPlace);
    assert!(watch_dir.join("item.dat").is_file());
    let managed_report = store
        .report(ManagedReportQuery { root: None })
        .expect("report");
    assert!(
        managed_report
            .roots
            .iter()
            .any(|r| r.id == watched.observed_root_id.as_deref().unwrap_or("")),
        "watch_in_place must add an explicit observe root"
    );

    // Global Undo restores both moved and moved_and_link folders and removes link + leases!
    let undo_job = engine.submit_undo().expect("submit undo");
    let undo_state = engine.wait_terminal(undo_job);
    assert_eq!(undo_state, Some(quickthorn_api::JobState::Completed));

    assert!(
        pw_path.join("index.html").is_file(),
        "playwright-report restored"
    );
    assert!(
        !pw_path.join(".quickthorn-lease.json").exists(),
        "lease removed on undo"
    );
    assert!(!moved_dest.exists());

    assert!(
        !quickthorn_platform::dir_link::is_dir_link(&target_path).unwrap(),
        "junction/symlink removed on undo"
    );
    assert!(target_path.join("build.bin").is_file(), "target restored");
    assert!(
        !target_path.join(".quickthorn-lease.json").exists(),
        "lease removed on undo"
    );
    assert!(!linked_dest.exists());
}

#[test]
fn t4_1_locations_query_includes_managed_roots_and_quarantine_and_opens_them() {
    use quickthorn_api::{LocationKind, PaneSide, Query, QueryResult};
    use quickthorn_core::{build_registry, handle_query, Keymap, Workspace};
    use quickthorn_vfs::{MountTable, VPath};

    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let unified = tmp.path().join("unified");
    let start_dir = tmp.path().join("start");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&unified).unwrap();
    fs::create_dir_all(&start_dir).unwrap();

    let store = ManagedStore::at(&cfg_dir);
    let add_unified: ManagedConfigEdit = serde_json::from_value(json!({
        "action": "add-location",
        "draft": {
            "id": "main",
            "mode": "allocate",
            "path": unified.display().to_string(),
            "kinds": ["all"]
        }
    }))
    .unwrap();
    store.edit_config(add_unified, false).unwrap();

    let start_vp = VPath::from_os_path(&start_dir).unwrap();
    let mut ws =
        Workspace::new(MountTable::platform_local(), start_vp.clone(), start_vp).expect("ws");
    ws.set_managed_store(store);

    let registry = build_registry().expect("registry");
    let keymap = Keymap::default();
    let result = handle_query(Some(&mut ws), &registry, &keymap, Query::Locations)
        .expect("Query::Locations");
    let QueryResult::Locations(locations) = result else {
        panic!("expected Locations result");
    };

    let managed: Vec<_> = locations
        .iter()
        .filter(|loc| loc.kind == LocationKind::Managed)
        .collect();
    assert!(
        managed.iter().any(|loc| loc.id == "managed:main"),
        "expected managed:main in {managed:?}"
    );
    assert!(
        managed
            .iter()
            .any(|loc| loc.id == "managed:main:quarantine"),
        "expected managed:main:quarantine in {managed:?}"
    );

    ws.open_location("managed:main", PaneSide::Left)
        .expect("open managed root");
    let expected_root =
        VPath::from_os_path(&fs::canonicalize(&unified).unwrap_or(unified.clone())).unwrap();
    let actual_root = ws
        .active_pane_local_os_path()
        .and_then(|p| VPath::from_os_path(&p).ok())
        .expect("active pane path");
    assert_eq!(actual_root, expected_root);

    ws.open_location("managed:main:quarantine", PaneSide::Left)
        .expect("open quarantine");
    assert!(unified.join(".quickthorn-quarantine").is_dir());
}

#[test]
fn t4_4_workspace_managed_scan_intake_and_shell_hook_queries() {
    use quickthorn_api::{
        ManagedIntakeAction, ManagedIntakeChoice, ManagedIntakeItemStatus, ManagedScanRequest,
        ManagedShellHookAction, ManagedShellHookShell, Query, QueryResult,
    };
    use quickthorn_core::{build_registry, handle_query, Keymap, Workspace};
    use quickthorn_vfs::{MountTable, VPath};
    use std::sync::Arc;

    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let unified = tmp.path().join("unified");
    let work_dir = tmp.path().join("work");
    let pw_repo = work_dir.join("web");
    let queue_dir = tmp.path().join("queue");
    let profile = tmp.path().join("test-profile.sh");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&unified).unwrap();
    fs::create_dir_all(pw_repo.join("playwright-report")).unwrap();
    fs::write(pw_repo.join("playwright.config.ts"), "export default {};\n").unwrap();
    fs::write(pw_repo.join("playwright-report").join("index.html"), b"ok").unwrap();
    fs::create_dir_all(&queue_dir).unwrap();

    let store = ManagedStore::at(&cfg_dir);
    let add_unified: ManagedConfigEdit = serde_json::from_value(json!({
        "action": "add-location",
        "draft": {
            "id": "main",
            "mode": "allocate",
            "path": unified.display().to_string(),
            "kinds": ["all"]
        }
    }))
    .unwrap();
    store.edit_config(add_unified, false).unwrap();

    let start_vp = VPath::from_os_path(&work_dir).unwrap();
    let mut ws =
        Workspace::new(MountTable::platform_local(), start_vp.clone(), start_vp).expect("ws");
    ws.set_managed_store(store);
    let provider = ws.vfs_provider();
    let journal = quickthorn_ops::Journal::open(queue_dir.join("journal.jsonl")).expect("journal");
    let identity = quickthorn_ops::ProviderIdentity::new(provider.stable_undo_identity().unwrap());
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            provider,
            identity,
            journal,
            ws.job_event_sink(),
        )
        .expect("engine"),
    );
    ws.attach_engine(engine);

    let registry = build_registry().expect("registry");
    let keymap = Keymap::default();

    let scan_res = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::ManagedScan {
            request: ManagedScanRequest {
                roots: vec![work_dir.display().to_string()],
                include_scratch: false,
                max_depth: None,
                max_entries: None,
                target_root: None,
            },
        },
    )
    .expect("ManagedScan");
    let QueryResult::ManagedScan(scan) = scan_res else {
        panic!("expected ManagedScan");
    };
    assert_eq!(scan.candidates.len(), 1);

    let intake_res = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::ManagedIntake {
            items: vec![ManagedIntakeChoice {
                path: scan.candidates[0].path.clone(),
                kind: scan.candidates[0].kind.clone(),
                tool: scan.candidates[0].tool.clone(),
                target_root: scan.candidates[0].target_root.clone(),
                action: ManagedIntakeAction::Move,
            }],
            dry_run: false,
        },
    )
    .expect("ManagedIntake");
    let QueryResult::ManagedIntake(intake) = intake_res else {
        panic!("expected ManagedIntake");
    };
    if cfg!(target_os = "macos") {
        // A move that Undo could not take back is put back at once.
        assert_eq!(intake.items[0].status, ManagedIntakeItemStatus::Failed);
        assert!(pw_repo.join("playwright-report").exists());
    } else {
        assert_eq!(intake.items[0].status, ManagedIntakeItemStatus::Moved);
        assert!(!pw_repo.join("playwright-report").exists());
    }

    let hook_res = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::ManagedShellHook {
            shell: ManagedShellHookShell::Bash,
            action: ManagedShellHookAction::Install,
            profile: Some(profile.display().to_string()),
            dry_run: false,
        },
    )
    .expect("ManagedShellHook");
    let QueryResult::ManagedShellHook(hook) = hook_res else {
        panic!("expected ManagedShellHook");
    };
    assert!(hook.installed);
    assert!(profile.is_file());
}

#[test]
fn hotlist_add_local_record_and_quarantine_open_errors() {
    use quickthorn_api::{
        Command, FavoritePathSegment, FavoriteTarget, HotlistAddArgs, PaneSide, Query, QueryResult,
    };
    use quickthorn_core::{
        build_registry, handle_command, handle_query, FavoriteStore, Keymap, Workspace,
    };
    use quickthorn_vfs::{MountTable, VPath};

    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_dir = tmp.path().join("cfg");
    let unified = tmp.path().join("managed");
    let hotlist_file = tmp.path().join("hotlist.toml");
    fs::create_dir_all(&unified).unwrap();

    let store = ManagedStore::at(&cfg_dir);
    let add_unified: ManagedConfigEdit = serde_json::from_value(json!({
        "action": "add-location",
        "draft": {
            "id": "main",
            "mode": "allocate",
            "path": unified.display().to_string(),
            "kinds": ["all"]
        }
    }))
    .unwrap();
    store.edit_config(add_unified, false).unwrap();

    let start_vpath = VPath::from_os_path(tmp.path()).unwrap();
    let mut ws = Workspace::new(
        MountTable::platform_local(),
        start_vpath.clone(),
        start_vpath,
    )
    .expect("workspace");
    ws.set_managed_store(store);
    let fav_store = FavoriteStore::at(&hotlist_file);
    ws.attach_hotlist_store(fav_store).expect("attach hotlist");

    // 1. Verify the exact JSON payload Desktop's Pin to Favorites sends to hotlist.add
    let vpath = VPath::from_os_path(&unified).unwrap();
    let segments: Vec<serde_json::Value> = vpath
        .segments()
        .iter()
        .map(|seg| json!({ "kind": "text", "value": seg.as_os_str().to_string_lossy() }))
        .collect();
    let args = json!({
        "record": {
            "id": "",
            "name": "main",
            "target": {
                "kind": "local",
                "segments": segments
            }
        }
    });
    let parsed: HotlistAddArgs = serde_json::from_value(args.clone()).expect("HotlistAddArgs");
    assert!(matches!(parsed, HotlistAddArgs::Fields(_)));

    let registry = build_registry().expect("registry");
    let keymap = Keymap::default();
    let res = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "hotlist.add".into(),
            args,
            binding_chord: None,
        },
    )
    .expect("hotlist.add succeeds");
    assert!(matches!(res, Some(QueryResult::FavoriteMutation(_))));

    let QueryResult::Hotlist(window) = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::Hotlist {
            offset: 0,
            len: 20,
            filter: None,
            expected_revision: None,
        },
    )
    .expect("hotlist query") else {
        panic!("expected Hotlist");
    };
    assert_eq!(window.entries.len(), 1);
    assert_eq!(window.entries[0].name, "main");
    assert!(matches!(
        &window.entries[0].target,
        FavoriteTarget::Local { segments } if !segments.is_empty() && matches!(segments[0], FavoritePathSegment::Text { .. })
    ));

    // 2. A regular file or directory link at `.quickthorn-quarantine` is refused instead of opening
    let quarantine = unified.join(".quickthorn-quarantine");
    fs::write(&quarantine, b"not a dir").unwrap();
    let err_file = ws
        .open_location("managed:main:quarantine", PaneSide::Left)
        .expect_err("file at quarantine path must be refused");
    assert!(
        err_file
            .to_string()
            .contains("because it is a link or not a folder"),
        "unexpected error for file quarantine: {err_file}"
    );
    fs::remove_file(&quarantine).unwrap();

    let decoy = tmp.path().join("decoy");
    fs::create_dir_all(&decoy).unwrap();
    quickthorn_platform::dir_link::create_dir_link(&quarantine, &decoy).expect("link");
    let err_link = ws
        .open_location("managed:main:quarantine", PaneSide::Left)
        .expect_err("link at quarantine path must be refused");
    assert!(
        err_link
            .to_string()
            .contains("because it is a link or not a folder"),
        "unexpected error for linked quarantine: {err_link}"
    );
}

#[test]
fn run_scheduled_auto_quarantines_closed_tmp_skips_protected_and_auto_purges() {
    use quickthorn_api::ManagedLocationDraft;
    use quickthorn_ops::Engine;
    use quickthorn_vfs::{MountTable, MountedProvider, VfsProvider};
    use std::path::PathBuf;
    use std::sync::Arc;
    use tempfile::tempdir;

    let tmp = tempdir().unwrap();
    let cfg_dir = tmp.path().join("cfg");
    let unified = tmp.path().join("managed");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&unified).unwrap();

    let store = ManagedStore::at(&cfg_dir);
    // Add unified all-kinds root WITHOUT auto_configure_tools — sessions.auto_env
    // must still default to true per Design Decision 3.
    store
        .edit_config(
            ManagedConfigEdit::AddLocation {
                draft: ManagedLocationDraft {
                    id: "main".into(),
                    path: unified.display().to_string(),
                    mode: ManagedRootMode::Allocate,
                    kind: None,
                    kinds: Some(vec!["all".into()]),
                    layout: None,
                    retain_days: None,
                    auto_quarantine: None,
                    auto_purge: None,
                    auto_configure_tools: false,
                },
            },
            false,
        )
        .expect("add unified root");
    let cfg = store.config().expect("effective config");
    assert!(
        cfg.effective.sessions.auto_env,
        "newly created unified all-kinds root must default sessions.auto_env to true"
    );

    // Helper to create an expired folder in a bucket with a valid bound lease.
    let write_expired_folder = |bucket: &str,
                                name: &str,
                                session: Option<&str>,
                                ended: Option<&str>,
                                pin: bool|
     -> PathBuf {
        let dir = unified.join(bucket).join(name);
        fs::create_dir_all(&dir).unwrap();
        let canonical = dunce::canonicalize(&dir).unwrap();
        let mut lease = serde_json::json!({
            "schema": "quickthorn.lease/v1",
            "kind": bucket,
            "producer": "test",
            "created": "2020-01-01T00:00:00Z",
            "retainUntil": "2020-01-02T00:00:00Z",
            "path": canonical.display().to_string(),
            "pin": pin,
        });
        if let Some(session_id) = session {
            lease["session"] = serde_json::json!(session_id);
        }
        if let Some(ended_at) = ended {
            lease["ended"] = serde_json::json!(ended_at);
        }
        fs::write(
            dir.join(".quickthorn-lease.json"),
            serde_json::to_vec_pretty(&lease).unwrap(),
        )
        .unwrap();
        fs::write(dir.join("payload.txt"), b"expired-data").unwrap();
        quickthorn_testkit::age_folder(&dir).unwrap();
        canonical
    };

    let closed_tmp = write_expired_folder(
        "tmp",
        "closed-run",
        Some("sess-closed"),
        Some("2020-01-01T01:00:00Z"),
        false,
    );
    let pinned_tmp = write_expired_folder(
        "tmp",
        "pinned-run",
        Some("sess-pinned"),
        Some("2020-01-01T01:00:00Z"),
        true,
    );
    let open_tmp = write_expired_folder("tmp", "open-run", Some("sess-open"), None, false);
    let closed_scratch = write_expired_folder(
        "scratch",
        "closed-scratch",
        Some("sess-scratch"),
        Some("2020-01-01T01:00:00Z"),
        false,
    );

    let open_queue =
        |queue_dir: &Path| -> Result<Arc<Engine>, quickthorn_core::managed::ManagedError> {
            let provider: Arc<dyn VfsProvider + Send + Sync> =
                Arc::new(MountedProvider::new(MountTable::platform_local()));
            fs::create_dir_all(queue_dir).unwrap();
            let journal = quickthorn_ops::Journal::open(queue_dir.join("journal.jsonl"))
                .expect("open journal");
            let identity = quickthorn_ops::ProviderIdentity::new(
                provider
                    .stable_undo_identity()
                    .expect("local platform mounts provide stable undo identity"),
            );
            Ok(Arc::new(
                Engine::open_with_provider_identity(provider, identity, journal, |_| {})
                    .expect("open engine"),
            ))
        };
    let trash = quickthorn_platform::trash::FakeTrash::new();

    // 1. Default policy (auto_quarantine off): moves nothing, counts expired folders as ready.
    let default_report = store
        .run_scheduled(open_queue, &trash)
        .expect("default scheduled run");
    assert_eq!(default_report.quarantined_count, 0);
    assert_eq!(default_report.ready_to_quarantine_count, 3); // closed_tmp + open_tmp + closed_scratch
    assert!(closed_tmp.is_dir());
    assert!(cfg_dir.join("last-report.json").is_file());

    // 2. Enable kind.tmp.auto_quarantine = true: moves closed_tmp to Quarantine,
    // skips pinned_tmp + open_tmp + closed_scratch, and writes last-report.json.
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "kind.tmp.auto_quarantine".into(),
                value: "true".into(),
            },
            false,
        )
        .expect("enable kind.tmp.auto_quarantine");

    let live = store
        .run_scheduled(open_queue, &trash)
        .expect("live scheduled run");
    assert_eq!(
        live.quarantined_count, 1,
        "only closed_tmp should be quarantined: {live:?}"
    );
    assert!(!closed_tmp.exists(), "closed_tmp moved out of tmp/");
    assert!(
        pinned_tmp.is_dir(),
        "pinned folder must not be auto-quarantined"
    );
    assert!(
        open_tmp.is_dir(),
        "open session folder must not be auto-quarantined"
    );
    assert!(closed_scratch.is_dir(), "scratch has auto_quarantine=false");
    assert_eq!(live.open_sessions_skipped.len(), 1);
    assert_eq!(Path::new(&live.open_sessions_skipped[0].path), open_tmp);

    let quarantine_base = dunce::canonicalize(&unified)
        .unwrap()
        .join(".quickthorn-quarantine");
    let mut receipts = Vec::new();
    for day in fs::read_dir(&quarantine_base).unwrap() {
        let day_path = day.unwrap().path();
        if day_path.is_dir() {
            for entry in fs::read_dir(&day_path).unwrap() {
                let p = entry.unwrap().path();
                if p.to_string_lossy().ends_with(".receipt.json") {
                    receipts.push(p);
                }
            }
        }
    }
    assert_eq!(receipts.len(), 1, "expected 1 quarantine receipt");
    let receipt_path = receipts.remove(0);
    let receipt_json: serde_json::Value =
        serde_json::from_slice(&fs::read(&receipt_path).unwrap()).unwrap();
    let quarantined_dest = PathBuf::from(receipt_json["destination"].as_str().unwrap());
    assert!(
        quarantined_dest.is_dir(),
        "closed_tmp is in Quarantine, not deleted permanently"
    );

    // last-report.json persisted for startup notice.
    let saved = store.last_report().unwrap().expect("last-report.json");
    assert_eq!(saved.quarantined_count, 1);

    // 3. Stage 2: enable quarantine_days = 1 + kind.tmp.auto_purge = true, backdate receipt,
    // verify auto_purge deletes the aged quarantined tmp folder.
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "root.main.quarantine_days".into(),
                value: "1".into(),
            },
            false,
        )
        .expect("set quarantine_days");
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "kind.tmp.auto_purge".into(),
                value: "true".into(),
            },
            false,
        )
        .expect("enable kind.tmp.auto_purge");

    let old_date_dir = quarantine_base.join("2020-01-01");
    fs::create_dir_all(&old_date_dir).unwrap();
    let old_dest = old_date_dir.join(quarantined_dest.file_name().unwrap());
    let old_receipt = old_date_dir.join(receipt_path.file_name().unwrap());
    fs::rename(&quarantined_dest, &old_dest).unwrap();
    let mut receipt_doc = receipt_json;
    receipt_doc["quarantinedAt"] = serde_json::json!("2020-01-01T00:00:00Z");
    receipt_doc["destination"] = serde_json::json!(old_dest.display().to_string());
    fs::write(
        &old_receipt,
        serde_json::to_vec_pretty(&receipt_doc).unwrap(),
    )
    .unwrap();
    fs::remove_file(&receipt_path).unwrap();

    let purge_run = store
        .run_scheduled(open_queue, &trash)
        .expect("auto purge run");
    assert_eq!(
        purge_run.purged_count, 1,
        "aged quarantined tmp should be auto-purged: {purge_run:?}"
    );
    assert!(!old_dest.exists(), "aged quarantined tmp deleted");
    assert!(
        pinned_tmp.is_dir(),
        "pinned folder still untouched even with auto_purge"
    );
    assert!(
        open_tmp.is_dir(),
        "open session still untouched even with auto_purge"
    );
}
