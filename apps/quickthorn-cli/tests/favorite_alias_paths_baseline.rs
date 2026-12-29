//! F4 characterization and deliberately red guards, owned by tasks 2.1/2.7/3.2.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
#![cfg(feature = "dev-fixtures")]

use quickthorn_api::{FavoriteMutation, FavoriteRecord, FolderSearchArgs, FolderSearchMode};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::json;
use std::{fs, process::Command, sync::Arc};

fn workspace() -> Workspace {
    let provider = FakeVfs::builder()
        .dir("/")
        .dir("/active")
        .build()
        .with_kind(ProviderKind::Local);
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(provider));
    Workspace::new(mounts, VPath::parse("/active").unwrap(), VPath::root()).unwrap()
}

fn search(ws: &Workspace, text: &str) -> quickthorn_api::FolderSearchWindow {
    ws.folder_search(FolderSearchArgs {
        mode: FolderSearchMode::Destination,
        source: quickthorn_api::FolderSearchSource::Favorites,
        text: text.into(),
        len: 20,
        ..Default::default()
    })
    .unwrap()
}

#[test]
fn favorite_alias_baseline_nonalias_golden_corpus() {
    let ws = workspace();
    // These are the shipped 8b classifications, captured before F4 changes.
    for (text, path_input, expected_path, expected_error) in [
        ("logs", false, None, Some("ordinary words are search text")),
        (
            "work @logs",
            false,
            None,
            Some("ordinary words are search text"),
        ),
        ("./@eaDir", true, Some("/active/@eaDir"), None),
        ("/data/@eaDir", true, Some("/data/@eaDir"), None),
        ("~/x", true, None, None),
        (
            "C:\\logs",
            true,
            if cfg!(windows) { Some("/C/logs") } else { None },
            if cfg!(windows) {
                None
            } else {
                Some("absolute path supported on this platform")
            },
        ),
        (
            "\\\\nas.example\\share\\logs",
            true,
            None,
            Some("save or choose the connection"),
        ),
    ] {
        assert_eq!(
            search(&ws, text).path_input,
            path_input,
            "classification: {text}"
        );
        let args = serde_json::from_value(json!({
            "path": text, "context": ws.capture_folder_context(None)
        }))
        .unwrap();
        let result = ws.resolve_folder_destination(args);
        if let Some(fragment) = expected_error {
            let error = result.expect_err(text).to_string();
            assert!(error.to_lowercase().contains(fragment), "{text}: {error}");
        } else {
            let result = result.unwrap_or_else(|error| panic!("{text}: {error}"));
            let expected = if text == "~/x" {
                let home =
                    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap();
                VPath::from_os_path(&std::path::PathBuf::from(home).join("x")).unwrap()
            } else {
                VPath::parse(expected_path.unwrap()).unwrap()
            };
            assert_eq!(
                result.target,
                favorite_local_target(&expected),
                "resolution: {text}"
            );
        }
    }
}

#[test]
fn favorite_alias_baseline_leading_at_subpath_is_explicit() {
    assert!(
        search(&workspace(), "@logs/2026").path_input,
        "@logs/2026 is currently classified as ordinary search text"
    );
}

#[test]
fn favorite_alias_baseline_find_root_reports_typed_unknown_alias() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = workspace();
    ws.attach_hotlist_store(FavoriteStore::at(dir.path().join("hotlist.toml")))
        .unwrap();
    let error = quickthorn_core::build_registry()
        .unwrap()
        .dispatch(&mut ws, "find.start", json!({"root":"@x","name":"*.txt"}))
        .expect_err("unknown alias must refuse before starting Find");
    let error: quickthorn_api::ApiError = error.into();
    let observed = serde_json::to_value(error).unwrap();
    assert_eq!(
        observed["kind"]["AliasPath"]["error"]["kind"], "unknown_alias",
        "{observed}"
    );
    assert!(ws.find_session().is_none());
}

#[test]
fn favorite_alias_baseline_ls_uses_alias_instead_of_relative_literal() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    let literal = dir.path().join("@x");
    fs::create_dir(&target).unwrap();
    fs::create_dir(&literal).unwrap();
    let expected = "resolved-alias-payload.txt";
    let decoy = "wrong-relative-folder.txt";
    fs::write(target.join(expected), b"alias target").unwrap();
    fs::write(literal.join(decoy), b"literal decoy").unwrap();
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut record = FavoriteRecord::folder(
        "",
        "Resolved target",
        favorite_local_target(&VPath::from_os_path(&fs::canonicalize(&target).unwrap()).unwrap()),
    );
    record.alias = Some("x".into());
    store
        .mutate(None, FavoriteMutation::Add { record })
        .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .current_dir(dir.path())
        .env("QUICKTHORN_HOTLIST_FILE", store.path())
        .args(["ls", "@x"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains(expected),
        "alias target must be listed, got:\n{stdout}"
    );
    assert!(
        !stdout.contains(decoy),
        "literal decoy must not be listed: {stdout}"
    );
}
