#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use super::*;
use clap::Parser;
use quickthorn_api::{FavoriteMutation, FavoriteRecord};
use std::fs;

fn fixture(dir: &Path) -> PathBuf {
    let path = dir.join("favorites.toml");
    let store = FavoriteStore::at(&path);
    let mut record = FavoriteRecord::folder(
        "",
        "Target",
        quickthorn_core::favorite_local_target(
            &quickthorn_vfs::VPath::from_os_path(&fs::canonicalize(dir).unwrap()).unwrap(),
        ),
    );
    record.alias = Some("proj".into());
    store
        .mutate(None, FavoriteMutation::Add { record })
        .unwrap();
    path
}

#[test]
fn alias_content_paths_snapshot_is_lazy_and_reuses_success_after_store_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let store = fixture(dir.path());
    let paths = ContentPaths::new(Some(store.clone()));
    assert_eq!(
        paths.resolve(Path::new("./@literal")).unwrap(),
        Path::new("./@literal")
    );
    assert!(
        paths.snapshot.get().is_none(),
        "plain arguments never initialize store IO"
    );
    let expected = dir.path().join("first");
    assert_eq!(paths.resolve(Path::new("@proj/first")).unwrap(), expected);
    fs::write(&store, b"not [toml").unwrap();
    assert_eq!(
        paths.resolve(Path::new("@proj/second")).unwrap(),
        expected.parent().unwrap().join("second")
    );
    fs::remove_file(&store).unwrap();
    assert!(
        paths.resolve(Path::new("@proj/third")).is_ok(),
        "the second and third alias cannot reopen the replaced/deleted store"
    );
}

#[test]
fn alias_content_paths_snapshot_reuses_failures_after_store_repair() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("favorites.toml");
    let paths = ContentPaths::new(Some(path.clone()));
    let error = paths.resolve(Path::new("@proj/first")).unwrap_err();
    assert!(error.to_string().contains("no_store"));
    fixture(dir.path());
    let error = paths.resolve(Path::new("@proj/second")).unwrap_err();
    let error = error.to_string();
    assert!(
        error.contains("no_store") && error.contains("@proj/second"),
        "{error}"
    );
    let fresh = ContentPaths::new(Some(path.clone()));
    fs::write(&path, "invalid = [").unwrap();
    assert!(fresh
        .resolve(Path::new("@proj/first"))
        .unwrap_err()
        .to_string()
        .contains("load_failed"));
    fs::remove_file(&path).unwrap();
    fixture(dir.path());
    assert!(fresh
        .resolve(Path::new("@proj/second"))
        .unwrap_err()
        .to_string()
        .contains("load_failed"));
}

#[test]
fn alias_content_paths_current_versions_are_readonly_even_with_writer_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(dir.path());
    let v2 = fs::read_to_string(&path).unwrap();
    let lock = dir.path().join("favorites.toml.lock");
    fs::write(&lock, b"writer sentinel").unwrap();
    for body in [v2.clone(), v2.replacen("version = 2", "version = 3", 1)] {
        fs::write(&path, &body).unwrap();
        let names = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        let paths = ContentPaths::new(Some(path.clone()));
        assert_eq!(paths.resolve(Path::new("@proj")).unwrap(), dir.path());
        assert_eq!(fs::read_to_string(&path).unwrap(), body);
        assert_eq!(fs::read(&lock).unwrap(), b"writer sentinel");
        assert_eq!(
            fs::read_dir(dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>(),
            names
        );
    }
}

#[test]
fn alias_content_paths_only_rewrites_listed_arguments() {
    // Explicit workspace store is literal, including its leading @ spelling.
    let mut command = crate::Cli::try_parse_from([
        "quickthorn-cli",
        "workspace",
        "--root",
        ".",
        "--hotlist-store",
        "@store",
        "--settings-store",
        "@settings",
        "--connections-store",
        "@connections",
        "--session-store",
        "@session",
        "--saved-searches-store",
        "@searches",
        "--queue",
        "@queue",
        "--drives-fixture",
        "@fixture",
        "--sftp-known-hosts",
        "@known-hosts",
    ])
    .unwrap()
    .command;
    resolve_content_paths(&mut command).unwrap();
    if let Commands::Workspace {
        root,
        hotlist_store,
        settings_store,
        connections_store,
        session_store,
        saved_searches_store,
        queue,
        drives_fixture,
        sftp_known_hosts,
        ..
    } = command
    {
        assert_eq!(root, Path::new("."));
        for (observed, expected) in [
            (hotlist_store, "@store"),
            (settings_store, "@settings"),
            (connections_store, "@connections"),
            (session_store, "@session"),
            (saved_searches_store, "@searches"),
            (queue, "@queue"),
            (drives_fixture, "@fixture"),
            (sftp_known_hosts, "@known-hosts"),
        ] {
            assert_eq!(observed.as_deref(), Some(Path::new(expected)));
        }
    } else {
        panic!("workspace");
    }
    for args in [
        vec!["quickthorn-cli", "write", "@literal"],
        vec!["quickthorn-cli", "rename", "@from", "@to"],
        vec!["quickthorn-cli", "new-file", "@literal"],
        vec!["quickthorn-cli", "ls", ".", "--fixture", "@fixture"],
        vec!["quickthorn-cli", "filter", ".", "@pattern"],
        vec![
            "quickthorn-cli",
            "multi-rename",
            "literal",
            "--search",
            "@search",
            "--replace",
            "@replace",
        ],
    ] {
        let mut command = crate::Cli::try_parse_from(args).unwrap().command;
        let before = format!("{command:?}");
        resolve_content_paths(&mut command).unwrap();
        assert_eq!(format!("{command:?}"), before);
    }
}

#[test]
fn alias_content_paths_large_file_is_bounded_and_not_rewritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("huge.toml");
    let file = fs::File::create(&path).unwrap();
    file.set_len(16 * 1024 * 1024 + 1).unwrap();
    let paths = ContentPaths::new(Some(path.clone()));
    let error = paths.resolve(Path::new("@proj")).unwrap_err().to_string();
    assert!(
        error.contains("load_failed") && error.contains("16777216"),
        "{error}"
    );
    assert_eq!(fs::metadata(path).unwrap().len(), 16 * 1024 * 1024 + 1);
}

#[test]
fn alias_content_paths_native_argument_adapter_keeps_every_unit() {
    use std::ffi::OsString;
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[b'n' as u16, 0xd800])
    };
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![b'n', 0xff])
    };
    let dir = tempfile::tempdir().unwrap();
    let store = fixture(dir.path());
    let paths = ContentPaths::new(Some(store));
    let mut argument = OsString::from("@proj/");
    argument.push(&name);
    assert_eq!(
        paths.resolve(Path::new(&argument)).unwrap(),
        dir.path().join(name)
    );
}
