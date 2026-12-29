#![allow(clippy::expect_used)]
use quickthorn_api::{FavoriteMutation, FavoriteRecord};
use quickthorn_core::favorite_state_store::FavoriteStateStore;
use quickthorn_core::{favorite_local_target, FavoriteStore};
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn workspace_binary_first_favorite_activation_persists_health_without_metadata_changes() {
    let dir = tempfile::tempdir().expect("directory");
    let root = dir.path().join("root");
    let target = root.join("alpha");
    std::fs::create_dir_all(&target).expect("folder");
    std::fs::write(target.join("landed.txt"), b"listed").expect("file");
    let native = std::fs::canonicalize(&target).expect("canonical target");
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder(
                    "alpha",
                    "Alpha",
                    favorite_local_target(
                        &quickthorn_vfs::VPath::from_os_path(&native).expect("target"),
                    ),
                ),
            },
        )
        .expect("favorite");
    let before = std::fs::read(store.path()).expect("metadata");
    let revision = store.load().expect("snapshot").revision();
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("workspace")
        .arg("--root")
        .arg(&root)
        .arg("--session-store")
        .arg(dir.path().join("session.toml"))
        .arg("--connections-store")
        .arg(dir.path().join("connections.toml"))
        .arg("--settings-store")
        .arg(dir.path().join("settings.toml"))
        .arg("--suggestions-store")
        .arg(dir.path().join("suggestions.toml"))
        .arg("--hotlist-store")
        .arg(store.path())
        .arg("--no-auto-reconnect")
        .arg("--fake-credentials")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("binary");
    let mut input = child.stdin.take().expect("input");
    writeln!(
        input,
        "exec hotlist.go {{\"name\":\"Alpha\",\"mode\":\"new_tab\"}}\nwait\nquery window left"
    )
    .expect("directives");
    drop(input);
    let output = child.wait_with_output().expect("complete child");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("landed.txt"),
        "actual favorite listing must land"
    );
    let state = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("fresh sidecar");
    assert!(state
        .favorite
        .iter()
        .find(|r| r.id == "alpha")
        .expect("recorded favorite")
        .health
        .as_ref()
        .expect("health")
        .last_success
        .is_some());
    assert_eq!(std::fs::read(store.path()).expect("metadata"), before);
    assert_eq!(store.load().expect("snapshot").revision(), revision);
}
