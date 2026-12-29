#![allow(clippy::expect_used)]
use quickthorn_api::{FavoriteMutation, FavoriteRecord};
use quickthorn_core::favorite_identity::{FavoriteHealthTargetGuard, FavoriteTargetDigest};
use quickthorn_core::favorite_state_store::{
    FavoriteHealthOutcome, FavoriteHealthUpdate, FavoriteStateDay, FavoriteStateStore,
    StateObservationOrder,
};
use quickthorn_core::{FavoriteStore, SettingsStore};
use quickthorn_platform::folder_identity::{
    FolderIdentityPort, IdentityCancelToken, IdentityCapture, OsFolderIdentity,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Output, Stdio};

fn setting(settings: &SettingsStore, favorites: &FavoriteStore, value: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["settings", "--store"])
        .arg(settings.path())
        .args(["set", "favorites.record_health", value])
        .env("QUICKTHORN_HOTLIST_FILE", favorites.path())
        .output()
        .expect("settings process")
}

#[test]
fn settings_only_cli_preserves_unloaded_favorites_and_corrupt_sidecar() {
    let dir = tempfile::tempdir().expect("fixture");
    let favorites = FavoriteStore::at(dir.path().join("unrelated.toml"));
    let state = FavoriteStateStore::for_favorites(&favorites);
    favorites
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder(
                    "unused",
                    "Unused",
                    quickthorn_core::favorite_local_target(
                        &quickthorn_vfs::VPath::parse("/unused").expect("target"),
                    ),
                ),
            },
        )
        .expect("unrelated favorites");
    let favorite_bytes = std::fs::read(favorites.path()).expect("favorite bytes");
    let state_bytes = b"invalid state TOML";
    std::fs::write(state.path(), state_bytes).expect("unrelated state");
    let settings = SettingsStore::at(dir.path().join("settings.toml"));
    let updated = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["settings", "--store"])
        .arg(settings.path())
        .args(["set", "ui.theme", "dark"])
        .env("QUICKTHORN_HOTLIST_FILE", favorites.path())
        .output()
        .expect("settings-only update");
    assert!(
        updated.status.success(),
        "{}",
        String::from_utf8_lossy(&updated.stderr)
    );
    let shown = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["settings", "--store"])
        .arg(settings.path())
        .env("QUICKTHORN_HOTLIST_FILE", favorites.path())
        .output()
        .expect("settings-only query");
    assert!(
        shown.status.success(),
        "{}",
        String::from_utf8_lossy(&shown.stderr)
    );
    assert!(String::from_utf8_lossy(&shown.stdout).contains("favorites.record_health=true"));
    assert_eq!(
        std::fs::read(favorites.path()).expect("unloaded favorites"),
        favorite_bytes
    );
    assert_eq!(
        std::fs::read(state.path()).expect("unloaded sidecar"),
        state_bytes
    );
    assert!(
        !state.corrupt_path().exists(),
        "settings-only paths never recover or clear the unrelated sidecar"
    );
}

#[test]
fn favorite_health_settings_cli_custom_env_failed_clear_restart_enable_is_empty() {
    let dir = tempfile::tempdir().expect("fixture");
    let favorites = FavoriteStore::at(dir.path().join("izbira-č.toml"));
    let root = dir.path().join("root");
    std::fs::create_dir_all(root.join("alpha")).expect("folder");
    std::fs::write(root.join("alpha/arrived.txt"), b"listed").expect("marker");
    let native = std::fs::canonicalize(root.join("alpha")).expect("native target");
    let target = quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&native).expect("target"),
    );
    let record = FavoriteRecord::folder("alpha", "Alpha", target.clone());
    favorites
        .mutate(
            None,
            FavoriteMutation::Add {
                record: record.clone(),
            },
        )
        .expect("save favorite");
    let state = FavoriteStateStore::for_favorites(&favorites);
    state
        .record_health(FavoriteHealthUpdate {
            id: record.id.clone(),
            target_guard: FavoriteHealthTargetGuard::for_record(&record),
            day: FavoriteStateDay::parse("2026-11-13").expect("day"),
            epoch: 0,
            outcome: FavoriteHealthOutcome::Success,
        })
        .expect("history");
    let mut seeded = state.load().expect("state");
    seeded.favorite[0].target = Some(FavoriteTargetDigest::for_target(&target).expect("digest"));
    seeded.favorite[0].captured_order = Some(StateObservationOrder::new(1, [7; 16]));
    seeded.favorite[0].identity_unsupported =
        Some(quickthorn_platform::folder_identity::IdentityUnsupported::FileSystem);
    std::fs::write(state.path(), toml::to_string(&seeded).expect("state"))
        .expect("identity fixture");
    let metadata = std::fs::read(favorites.path()).expect("metadata");
    let revision = favorites.load().expect("favorites").revision();
    let settings = SettingsStore::at(dir.path().join("settings.toml"));
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.lock_path())
        .expect("state lock");
    lock.lock().expect("hold actual OS lock");
    let failed = setting(&settings, &favorites, "false");
    assert!(
        !failed.status.success(),
        "a failed durable clear cannot claim success"
    );
    assert!(
        !settings
            .load()
            .expect("persisted off")
            .favorites
            .record_health
    );
    assert!(
        state.load().expect("old disk history").favorite[0]
            .health
            .is_some(),
        "the lock must actually prevent clearing"
    );
    lock.unlock().expect("release state lock");
    let enabled = setting(&settings, &favorites, "true");
    assert!(
        enabled.status.success(),
        "{}",
        String::from_utf8_lossy(&enabled.stderr)
    );
    let loaded = state.load().expect("fresh process state");
    assert!(loaded.health_enabled);
    assert!(loaded.health_epoch > seeded.health_epoch);
    assert!(
        loaded.favorite[0].health.is_none(),
        "restart enable cannot expose the old history"
    );
    assert_eq!(loaded.favorite[0].target, seeded.favorite[0].target);
    assert_eq!(
        loaded.favorite[0].captured_order,
        seeded.favorite[0].captured_order
    );
    assert_eq!(
        loaded.favorite[0].identity_unsupported,
        seeded.favorite[0].identity_unsupported
    );
    assert!(
        settings
            .load()
            .expect("enabled settings")
            .favorites
            .record_health
    );
    // Keep a real workspace process on its observed old epoch while another
    // process completes both transitions. Its later capture may still publish.
    let mut stale = workspace_process(&root, &settings, &favorites);
    let mut input = stale.stdin.take().expect("stale input");
    let mut output = BufReader::new(stale.stdout.take().expect("stale output"));
    writeln!(input, "query-api \"Settings\"").expect("startup barrier");
    input.flush().expect("send startup barrier");
    let mut line = String::new();
    loop {
        line.clear();
        if output.read_line(&mut line).expect("query response") == 0 {
            drop(input);
            let ended = stale.wait_with_output().expect("failed workspace exited");
            panic!(
                "workspace must answer typed settings: {}",
                String::from_utf8_lossy(&ended.stderr)
            );
        }
        if line.contains("\"Settings\"") {
            break;
        }
    }
    let observed_epoch = state.load().expect("observed header").health_epoch;
    assert!(setting(&settings, &favorites, "false").status.success());
    assert!(setting(&settings, &favorites, "true").status.success());
    let advanced = state.load().expect("new epoch");
    assert!(advanced.health_epoch > observed_epoch);
    writeln!(
        input,
        "exec hotlist.go {{\"name\":\"Alpha\",\"mode\":\"new_tab\"}}\nwait\nquery window left"
    )
    .expect("old-process activation");
    drop(input);
    let mut remaining = String::new();
    output
        .read_to_string(&mut remaining)
        .expect("remaining output");
    assert!(stale.wait().expect("old process exit").success());
    assert!(
        remaining.contains("arrived.txt"),
        "old process still navigates"
    );
    assert!(
        state.load().expect("fenced old-process health").favorite[0]
            .health
            .is_none(),
        "another process's old observed epoch cannot revive health"
    );
    let disabled = setting(&settings, &favorites, "false");
    assert!(
        disabled.status.success(),
        "{}",
        String::from_utf8_lossy(&disabled.stderr)
    );
    let opens = 5;
    let opened = open_favorites(&root, &settings, &favorites, opens);
    assert_eq!(
        opened.matches("arrived.txt").count(),
        opens,
        "every actual favorite listing lands"
    );
    let while_off = state.load().expect("off opens");
    assert!(!while_off.health_enabled);
    assert!(while_off.favorite[0].health.is_none());
    match OsFolderIdentity
        .capture(&native, &IdentityCancelToken::new())
        .expect("independent identity")
    {
        IdentityCapture::Captured(expected) => {
            assert_eq!(while_off.favorite[0].identity.as_ref(), Some(&expected))
        }
        IdentityCapture::Unsupported(reason) => {
            assert_eq!(while_off.favorite[0].identity_unsupported, Some(reason))
        }
    }
    assert!(setting(&settings, &favorites, "true").status.success());
    let fresh = state.load().expect("enabled empty");
    assert!(fresh.favorite[0].health.is_none());
    assert!(fresh.health_epoch > while_off.health_epoch);
    assert!(open_favorites(&root, &settings, &favorites, 1).contains("arrived.txt"));
    assert!(state.load().expect("next actual completion").favorite[0]
        .health
        .as_ref()
        .expect("health")
        .last_success
        .is_some());
    let invalid = setting(&settings, &favorites, "0");
    assert!(!invalid.status.success(), "strict existing boolean parser");
    assert_eq!(std::fs::read(favorites.path()).expect("metadata"), metadata);
    assert_eq!(favorites.load().expect("revision").revision(), revision);
}

fn open_favorites(
    root: &std::path::Path,
    settings: &SettingsStore,
    favorites: &FavoriteStore,
    count: usize,
) -> String {
    let mut child = workspace_process(root, settings, favorites);
    let mut input = child.stdin.take().expect("input");
    for _ in 0..count {
        writeln!(
            input,
            "exec hotlist.go {{\"name\":\"Alpha\",\"mode\":\"new_tab\"}}\nwait\nquery window left"
        )
        .expect("directives");
    }
    drop(input);
    let output = child.wait_with_output().expect("workspace exited");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn workspace_process(
    root: &std::path::Path,
    settings: &SettingsStore,
    favorites: &FavoriteStore,
) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--settings-store")
        .arg(settings.path())
        .arg("--hotlist-store")
        .arg(favorites.path())
        .arg("--session-store")
        .arg(root.join("session.toml"))
        .arg("--connections-store")
        .arg(root.join("connections.toml"))
        .arg("--suggestions-store")
        .arg(root.join("suggestions.toml"))
        .args(["--no-auto-reconnect", "--fake-credentials"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("workspace binary")
}
