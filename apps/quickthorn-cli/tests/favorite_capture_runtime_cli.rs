#![allow(clippy::expect_used)]
use quickthorn_api::{FavoriteMutation, FavoriteRecord};
use quickthorn_core::favorite_identity::FavoriteTargetDigest;
use quickthorn_core::favorite_state_store::FavoriteStateStore;
use quickthorn_core::{favorite_local_target, FavoriteStore};
use quickthorn_platform::folder_identity::{
    FolderIdentityPort, IdentityCancelToken, IdentityCapture, OsFolderIdentity,
};
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn workspace_binary_backfills_native_identity_after_actual_favorite_listing() {
    let dir = tempfile::tempdir().expect("fixture");
    let root = dir.path().join("root");
    let folder = root.join("alpha");
    std::fs::create_dir_all(&folder).expect("folder");
    std::fs::write(folder.join("identity-arrival.txt"), b"landed").expect("listing marker");
    let native = std::fs::canonicalize(&folder).expect("native target");
    let target =
        favorite_local_target(&quickthorn_vfs::VPath::from_os_path(&native).expect("target"));
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder("alpha", "Alpha", target.clone()),
            },
        )
        .expect("pre-upgrade favorite");
    let bytes = std::fs::read(store.path()).expect("metadata");
    let revision = store.load().expect("snapshot").revision();
    let state_store = FavoriteStateStore::for_favorites(&store);
    assert!(!state_store.path().exists());
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["workspace", "--root"])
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
        .args(["--no-auto-reconnect", "--fake-credentials"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("actual workspace binary");
    let mut input = child.stdin.take().expect("stdin");
    writeln!(
        input,
        "exec hotlist.go {{\"name\":\"Alpha\",\"mode\":\"new_tab\"}}\nwait\nquery window left"
    )
    .expect("directives");
    drop(input);
    let output = child.wait_with_output().expect("child exited");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("identity-arrival.txt"));
    let state = state_store.load().expect("fresh durable state");
    let recorded = state
        .favorite
        .iter()
        .find(|record| record.id == "alpha")
        .expect("favorite state");
    match OsFolderIdentity
        .capture(&native, &IdentityCancelToken::new())
        .expect("independent native fixture identity")
    {
        IdentityCapture::Captured(expected) => {
            assert_eq!(recorded.identity.as_ref(), Some(&expected));
            assert!(recorded.identity_unsupported.is_none());
        }
        IdentityCapture::Unsupported(reason) => {
            assert!(recorded.identity.is_none());
            assert_eq!(recorded.identity_unsupported, Some(reason));
        }
    }
    assert_eq!(
        recorded.target.as_ref(),
        Some(&FavoriteTargetDigest::for_target(&target).expect("fixture digest"))
    );
    assert!(recorded.captured_order.is_some());
    assert!(recorded
        .health
        .as_ref()
        .expect("same success transaction")
        .last_success
        .is_some());
    assert_eq!(std::fs::read(store.path()).expect("metadata"), bytes);
    assert_eq!(store.load().expect("snapshot").revision(), revision);
}
