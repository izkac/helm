#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_api::{FavoriteMutation, FavoriteRecord, FavoriteTarget};
use quickthorn_core::{favorite_local_target, FavoriteStore};
use quickthorn_vfs::VPath;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(cwd: &Path, store: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .current_dir(cwd)
        .env("QUICKTHORN_HOTLIST_FILE", store)
        .args(args)
        .output()
        .unwrap()
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn fixture(dir: &Path) -> FavoriteStore {
    fs::create_dir(dir.join("target")).unwrap();
    fs::create_dir(dir.join("target/src")).unwrap();
    fs::write(
        dir.join("target/src/payload.txt"),
        b"alias-content-marker\n",
    )
    .unwrap();
    let store = FavoriteStore::at(dir.join("favorites.toml"));
    let mut record = FavoriteRecord::folder(
        "",
        "Project",
        favorite_local_target(
            &VPath::from_os_path(&fs::canonicalize(dir.join("target")).unwrap()).unwrap(),
        ),
    );
    record.alias = Some("PrÖj".into());
    store
        .mutate(None, FavoriteMutation::Add { record })
        .unwrap();
    let mut record = FavoriteRecord::folder(
        "",
        "Server",
        FavoriteTarget::SavedConnection {
            connection_id: "durable-server-id".into(),
            relative_path: "root".into(),
        },
    );
    record.alias = Some("server".into());
    store
        .mutate(None, FavoriteMutation::Add { record })
        .unwrap();
    store
}

#[test]
fn alias_content_paths_listing_view_and_find_use_real_target() {
    let dir = tempfile::tempdir().unwrap();
    let store = fixture(dir.path());
    let native = dir.path().join("target/src");
    for suffix in [vec![], vec!["--len", "1"]] {
        let mut alias = vec!["ls", "@pröj/src"];
        alias.extend(&suffix);
        let mut concrete = vec!["ls", native.to_str().unwrap()];
        concrete.extend(&suffix);
        assert_eq!(
            success(run(dir.path(), store.path(), &alias)),
            success(run(dir.path(), store.path(), &concrete))
        );
    }
    assert!(success(run(
        dir.path(),
        store.path(),
        &["sort", "@pröj/src", "--key", "name"]
    ))
    .contains("payload.txt"));
    assert!(success(run(
        dir.path(),
        store.path(),
        &["filter", "@pröj/src", "payload"]
    ))
    .contains("payload.txt"));
    assert!(success(run(
        dir.path(),
        store.path(),
        &["view", "@pröj/src/payload.txt"]
    ))
    .contains("alias-content-marker"));
    assert!(success(run(
        dir.path(),
        store.path(),
        &["find", "--root", "@pröj/src", "--name", "payload.txt"]
    ))
    .contains("payload.txt"));
    fs::create_dir(dir.path().join("target/another")).unwrap();
    fs::write(dir.path().join("target/another/second.txt"), b"second-root").unwrap();
    let hits = success(run(
        dir.path(),
        store.path(),
        &[
            "find",
            "--root",
            "@pröj/src",
            "--root",
            "@pröj/another",
            "--name",
            "*.txt",
        ],
    ));
    assert!(
        hits.contains("payload.txt") && hits.contains("second.txt"),
        "{hits}"
    );
}

#[test]
fn alias_content_paths_every_content_surface_refuses_unknown_and_remote_locally() {
    let dir = tempfile::tempdir().unwrap();
    let store = fixture(dir.path());
    for alias in ["@missing", "@server/logs"] {
        let calls = [
            vec!["ls", alias],
            vec!["sort", alias, "--key", "name"],
            vec!["filter", alias, "anything"],
            vec!["watch", alias, "--take", "0"],
            vec!["find", "--root", alias],
            vec!["view", alias],
            vec!["edit", alias],
            vec!["terminal", alias],
            vec!["copy", "literal", alias],
            vec!["move", alias, "literal"],
            vec!["multi-rename", alias],
            vec!["workspace", "--root", alias],
        ];
        for args in calls {
            let output = run(dir.path(), store.path(), &args);
            assert!(!output.status.success(), "{args:?}");
            let error = String::from_utf8_lossy(&output.stderr);
            if alias == "@missing" {
                assert!(
                    error.contains("unknown_alias") && error.contains("./@missing"),
                    "{args:?}: {error}"
                );
            } else {
                assert!(
                    error.contains("local_only")
                        && error.contains("server")
                        && error.contains("durable-server-id")
                        && error.contains("quickthorn-cli workspace"),
                    "{args:?}: {error}"
                );
            }
        }
    }
}

#[test]
fn alias_content_paths_literal_escape_and_plain_arguments_ignore_broken_store() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("@types")).unwrap();
    fs::write(dir.path().join("@types/literal.txt"), b"literal").unwrap();
    let broken = dir.path().join("broken.toml");
    fs::write(&broken, b"not = [toml").unwrap();
    assert!(success(run(dir.path(), &broken, &["ls", "./@types"])).contains("literal.txt"));
    assert!(success(run(
        dir.path(),
        &broken,
        &["ls", dir.path().to_str().unwrap()]
    ))
    .contains("@types"));
    assert_eq!(fs::read(&broken).unwrap(), b"not = [toml");
}

#[test]
fn alias_content_paths_legacy_store_requires_migration_without_touching_it() {
    let dir = tempfile::tempdir().unwrap();
    for body in ["version = 1\n", ""] {
        let store = dir.path().join("legacy.toml");
        fs::write(&store, body).unwrap();
        let output = run(dir.path(), &store, &["ls", "@proj"]);
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("migration_required") && error.contains("workspace"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&store).unwrap(), body);
        assert!(!dir.path().join("legacy.toml.v1.bak").exists());
        assert!(!dir.path().join("legacy.toml.lock").exists());
    }
}

#[test]
fn alias_content_paths_copy_move_and_multi_rename_apply_multiple_alias_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let store = fixture(dir.path());
    fs::create_dir(dir.path().join("target/dest")).unwrap();
    let queue = dir.path().join("queue");
    fs::create_dir(&queue).unwrap();
    let queue = queue.to_str().unwrap();
    success(run(
        dir.path(),
        store.path(),
        &[
            "copy",
            "@pröj/src/payload.txt",
            "@pröj/dest",
            "--queue",
            queue,
            "--wait",
        ],
    ));
    assert_eq!(
        fs::read(dir.path().join("target/dest/payload.txt")).unwrap(),
        b"alias-content-marker\n"
    );
    success(run(
        dir.path(),
        store.path(),
        &[
            "multi-rename",
            "@pröj/dest/payload.txt",
            "--search",
            "payload",
            "--replace",
            "renamed",
        ],
    ));
    assert!(dir.path().join("target/dest/renamed.txt").exists());
    success(run(
        dir.path(),
        store.path(),
        &[
            "move",
            "@pröj/dest/renamed.txt",
            "@pröj/src",
            "--queue",
            queue,
            "--wait",
        ],
    ));
    assert!(dir.path().join("target/src/renamed.txt").exists());
    assert!(!dir.path().join("target/dest/renamed.txt").exists());
}

// macOS refuses to create a name that is not UTF-8.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn alias_content_paths_native_base_and_rest_are_real_file_identity() {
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
    let native_base = dir.path().join(&name);
    fs::create_dir(&native_base).unwrap();
    fs::write(native_base.join(&name), b"native-byte-payload\n").unwrap();
    let store = FavoriteStore::at(dir.path().join("favorites.toml"));
    let mut record = FavoriteRecord::folder(
        "",
        "Native",
        favorite_local_target(
            &VPath::from_os_path(&fs::canonicalize(&native_base).unwrap()).unwrap(),
        ),
    );
    record.alias = Some("native".into());
    store
        .mutate(None, FavoriteMutation::Add { record })
        .unwrap();
    assert!(success(
        Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .env("QUICKTHORN_HOTLIST_FILE", store.path())
            .args(["ls", "@native"])
            .output()
            .unwrap()
    )
    .contains("n�"));
    let mut argument = OsString::from("@native/");
    argument.push(&name);
    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .env("QUICKTHORN_HOTLIST_FILE", store.path())
        .arg("view")
        .arg(&argument)
        .output()
        .unwrap();
    let absolute = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .env("QUICKTHORN_HOTLIST_FILE", store.path())
        .arg("view")
        .arg(native_base.join(&name))
        .output()
        .unwrap();
    // Both forms refuse a name that a command argument cannot carry (F78).
    assert!(!output.status.success());
    assert_eq!(output.status.code(), absolute.status.code());
    assert_eq!(output.stderr, absolute.stderr);
    assert!(String::from_utf8_lossy(&output.stderr).contains("not valid Unicode"));
    assert!(output.stdout.is_empty());
    let destination = dir.path().join("copied");
    fs::create_dir(&destination).unwrap();
    let queue = dir.path().join("queue");
    fs::create_dir(&queue).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .env("QUICKTHORN_HOTLIST_FILE", store.path())
        .arg("copy")
        .arg(argument)
        .arg(&destination)
        .arg("--queue")
        .arg(&queue)
        .arg("--wait")
        .output()
        .unwrap();
    let absolute_queue = dir.path().join("absolute-queue");
    fs::create_dir(&absolute_queue).unwrap();
    let absolute = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("copy")
        .arg(native_base.join(&name))
        .arg(&destination)
        .arg("--queue")
        .arg(absolute_queue)
        .arg("--wait")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(output.status.code(), absolute.status.code());
    assert_eq!(output.stderr, absolute.stderr);
    assert!(String::from_utf8_lossy(&output.stderr).contains("not valid Unicode"));
    assert!(fs::read_dir(&destination).unwrap().next().is_none());
}

#[test]
fn alias_content_paths_store_precedence_and_plain_workspace_attachment() {
    use std::io::Write;
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    #[cfg(target_os = "macos")]
    let default_path = base.join("Library/Application Support/quickthorn/hotlist.toml");
    #[cfg(not(target_os = "macos"))]
    let default_path = base.join("quickthorn/hotlist.toml");
    let env_path = base.join("env.toml");
    let explicit_path = base.join("@explicit.toml");
    for (store_path, marker) in [
        (&default_path, "default-target"),
        (&env_path, "environment-target"),
        (&explicit_path, "explicit-target"),
    ] {
        fs::create_dir_all(store_path.parent().unwrap()).unwrap();
        let target = base.join(marker);
        fs::create_dir(&target).unwrap();
        fs::write(target.join(marker), marker).unwrap();
        let mut record = FavoriteRecord::folder(
            "",
            marker,
            favorite_local_target(
                &VPath::from_os_path(&fs::canonicalize(target).unwrap()).unwrap(),
            ),
        );
        record.alias = Some("chosen".into());
        FavoriteStore::at(store_path)
            .mutate(None, FavoriteMutation::Add { record })
            .unwrap();
    }
    let command = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command
            .current_dir(base)
            .env("HOME", base)
            .env("XDG_DATA_HOME", base)
            .env("LOCALAPPDATA", base)
            .env_remove("QUICKTHORN_HOTLIST_FILE");
        command
    };
    assert!(success(command().args(["ls", "@chosen"]).output().unwrap()).contains("default-target"));
    assert!(success(
        command()
            .env("QUICKTHORN_HOTLIST_FILE", &env_path)
            .args(["ls", "@chosen"])
            .output()
            .unwrap()
    )
    .contains("environment-target"));
    for (index, (root, explicit, expected)) in [
        ("@chosen", true, "explicit-target"),
        ("@chosen", false, "environment-target"),
        (".", false, "environment-target"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut cmd = command();
        cmd.env("QUICKTHORN_HOTLIST_FILE", &env_path)
            .args([
                "workspace",
                "--root",
                root,
                "--no-auto-reconnect",
                "--fake-credentials",
            ])
            .arg("--session-store")
            .arg(base.join(format!("session-{index}.toml")))
            .arg("--connections-store")
            .arg(base.join("connections.toml"))
            .arg("--settings-store")
            .arg(base.join("settings.toml"))
            .arg("--saved-searches-store")
            .arg(base.join("searches.json"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if explicit {
            cmd.args(["--hotlist-store", "@explicit.toml"]);
        }
        let mut child = cmd.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"query path left\nquery hotlist\n")
            .unwrap();
        let out = success(child.wait_with_output().unwrap());
        let hotlist = out
            .lines()
            .find(|line| line.starts_with("hotlist: "))
            .unwrap();
        assert!(hotlist.contains(expected), "{out}");
        for loser in ["default-target", "environment-target", "explicit-target"] {
            if loser != expected {
                assert!(!hotlist.contains(loser), "{out}");
            }
        }
        if root == "@chosen" {
            let path = out.lines().find(|line| line.starts_with("path: ")).unwrap();
            assert!(path.contains(expected), "{out}");
        }
    }
}
