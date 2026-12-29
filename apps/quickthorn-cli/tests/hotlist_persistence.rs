//! Product-loop proof that the CLI hotlist survives between processes.
#![allow(clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn isolated_cli(environment: &Path) -> Command {
    let home = environment.join("home");
    let config = environment.join("config");
    let data = environment.join("data");
    let local_data = environment.join("local-data");
    fs::create_dir_all(&home).expect("HOME");
    fs::create_dir_all(&config).expect("XDG_CONFIG_HOME");
    fs::create_dir_all(&data).expect("XDG_DATA_HOME");
    fs::create_dir_all(&local_data).expect("LOCALAPPDATA");

    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .env_clear()
        // Windows needs these to find a temp dir and load system DLLs.
        .envs(
            ["SystemRoot", "TEMP", "TMP"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        )
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| OsString::from("")),
        )
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", config)
        .env("XDG_DATA_HOME", data)
        .env("LOCALAPPDATA", local_data);
    command
}

fn isolated_workspace(
    root: &Path,
    environment: &Path,
    hotlist_store: Option<&Path>,
    session_store: &Path,
) -> Command {
    let stores = environment.join("stores");
    fs::create_dir_all(&stores).expect("store directory");

    let mut command = isolated_cli(environment);
    command
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(session_store)
        .arg("--connections-store")
        .arg(stores.join("connections.toml"))
        .arg("--settings-store")
        .arg(stores.join("settings.toml"))
        .arg("--no-auto-reconnect")
        .arg("--fake-credentials")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(hotlist_store) = hotlist_store {
        command.arg("--hotlist-store").arg(hotlist_store);
    }
    command
}

fn default_hotlist_path(environment: &Path) -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        environment
            .join("data")
            .join("quickthorn")
            .join("hotlist.toml")
    }
    #[cfg(target_os = "macos")]
    {
        environment
            .join("home")
            .join("Library")
            .join("Application Support")
            .join("quickthorn")
            .join("hotlist.toml")
    }
    #[cfg(windows)]
    {
        environment
            .join("local-data")
            .join("quickthorn")
            .join("hotlist.toml")
    }
}

fn run_script(mut command: Command, script: &str) -> Output {
    let mut child = command
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("workspace script");
    child.wait_with_output().expect("workspace completion")
}

/// The VFS path the CLI reports for `path` (`/C/…` on Windows).
fn canonical(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(
        &fs::canonicalize(path).expect("fixture path must canonicalize"),
    )
    .expect("fixture path maps into VFS space")
    .display()
}

#[test]
fn hotlist_persists_in_order_and_navigates_across_cli_processes() {
    let fixture = tempfile::tempdir().expect("fixture");
    let unique = fixture
        .path()
        .file_name()
        .expect("tempdir basename")
        .to_string_lossy();
    let saved_first = fixture.path().join(format!("saved-first-{unique}"));
    let saved_second = fixture.path().join(format!("saved-second-{unique}"));
    let starts_elsewhere = fixture.path().join("starts-elsewhere");
    fs::create_dir(&saved_first).expect("first saved directory");
    fs::create_dir(&saved_second).expect("second saved directory");
    fs::create_dir(&starts_elsewhere).expect("second process root");

    let shared_hotlist = fixture.path().join("shared-hotlist.toml");
    let first_environment = fixture.path().join("process-1");
    let second_environment = fixture.path().join("process-2");
    let first_session = first_environment.join("session-1.toml");
    let second_session = second_environment.join("session-2.toml");

    let first_path = canonical(&saved_first);
    let second_path = canonical(&saved_second);
    let first_name = saved_first
        .file_name()
        .expect("first basename")
        .to_string_lossy();
    let second_name = saved_second
        .file_name()
        .expect("second basename")
        .to_string_lossy();
    let navigate_second =
        serde_json::to_string(&second_path).expect("VPath JSON for second directory");

    let first = run_script(
        isolated_workspace(
            &saved_first,
            &first_environment,
            Some(&shared_hotlist),
            &first_session,
        ),
        &format!("exec hotlist.add\nnavigate {navigate_second}\nexec hotlist.add\n"),
    );
    assert!(
        first.status.success(),
        "first process stderr:\n{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(shared_hotlist.is_file(), "the first process must save H");

    let go_first = serde_json::json!({ "name": first_name });
    let second = run_script(
        isolated_workspace(
            &starts_elsewhere,
            &second_environment,
            Some(&shared_hotlist),
            &second_session,
        ),
        &format!("query hotlist\nexec hotlist.go {go_first}\nquery path left\n"),
    );
    assert!(
        second.status.success(),
        "second process stderr:\n{}",
        String::from_utf8_lossy(&second.stderr)
    );

    let stdout = String::from_utf8(second.stdout).expect("stdout");
    let page: quickthorn_api::HotlistWindow = serde_json::from_str(
        stdout
            .lines()
            .next()
            .expect("page")
            .strip_prefix("hotlist: ")
            .expect("hotlist record"),
    )
    .expect("typed page");
    assert_eq!(page.total, 2);
    assert_eq!(
        page.entries
            .iter()
            .map(|record| (record.name.as_str(), record.path.as_str()))
            .collect::<Vec<_>>(),
        [
            (first_name.as_ref(), first_path.as_str()),
            (second_name.as_ref(), second_path.as_str())
        ]
    );
    let saved = quickthorn_core::FavoriteStore::at(&shared_hotlist)
        .load()
        .expect("durable records");
    assert_eq!(page.entries[0].id, saved.entries()[0].id);
    assert_eq!(
        page.entries[1].target,
        *saved.entries()[1].folder_target().expect("folder")
    );
    assert_eq!(
        stdout.lines().last(),
        Some(format!("path: {first_path}").as_str())
    );
    assert_ne!(
        first_session, second_session,
        "session state must not be shared"
    );
}

#[test]
fn omitted_hotlist_flag_uses_the_isolated_platform_default() {
    let fixture = tempfile::tempdir().expect("fixture");
    let saved = fixture.path().join("saved-by-default");
    let elsewhere = fixture.path().join("elsewhere");
    fs::create_dir(&saved).expect("saved directory");
    fs::create_dir(&elsewhere).expect("elsewhere directory");
    let environment = fixture.path().join("shared-environment");

    let first = run_script(
        isolated_workspace(
            &saved,
            &environment,
            None,
            &environment.join("session-1.toml"),
        ),
        "exec hotlist.add\n",
    );
    assert!(
        first.status.success(),
        "default-store add stderr:\n{}",
        String::from_utf8_lossy(&first.stderr)
    );

    let second = run_script(
        isolated_workspace(
            &elsewhere,
            &environment,
            None,
            &environment.join("session-2.toml"),
        ),
        "query hotlist\n",
    );
    assert!(
        second.status.success(),
        "default-store query stderr:\n{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let saved = canonical(&saved);
    let stdout = String::from_utf8(second.stdout).expect("stdout");
    let page: quickthorn_api::HotlistWindow = serde_json::from_str(
        stdout
            .trim()
            .strip_prefix("hotlist: ")
            .expect("hotlist record"),
    )
    .expect("typed page");
    assert_eq!(page.total, 1);
    assert_eq!(page.entries[0].name, "saved-by-default");
    assert_eq!(page.entries[0].path.as_str(), saved);
}

#[test]
fn hotlist_load_and_save_failures_exit_nonzero_with_typed_help() {
    let fixture = tempfile::tempdir().expect("fixture");
    let root = fixture.path().join("root");
    fs::create_dir(&root).expect("root");

    let malformed = fixture.path().join("malformed-hotlist.toml");
    fs::write(&malformed, "version = 1\nunknown = true\n").expect("malformed hotlist");
    let malformed_environment = fixture.path().join("malformed-environment");
    let load = run_script(
        isolated_workspace(
            &root,
            &malformed_environment,
            Some(&malformed),
            &malformed_environment.join("session.toml"),
        ),
        "query hotlist\n",
    );
    assert!(
        !load.status.success(),
        "malformed hotlist must fail startup"
    );
    let load_stderr = String::from_utf8_lossy(&load.stderr);
    assert!(
        load_stderr.contains("HotlistSyntax"),
        "stderr: {load_stderr}"
    );
    assert!(
        load_stderr.contains(&malformed.to_string_lossy().into_owned()),
        "stderr must name the file: {load_stderr}"
    );
    assert!(load_stderr.contains("hint:"), "stderr: {load_stderr}");

    let unwritable = fixture.path().join("unwritable-hotlist.toml");
    fs::create_dir(fixture.path().join("unwritable-hotlist.toml.lock"))
        .expect("directory blocks the writer lock file");
    let unwritable_environment = fixture.path().join("unwritable-environment");
    let save = run_script(
        isolated_workspace(
            &root,
            &unwritable_environment,
            Some(&unwritable),
            &unwritable_environment.join("session.toml"),
        ),
        "exec hotlist.add\n",
    );
    assert!(
        !save.status.success(),
        "failed hotlist save must fail the process"
    );
    let save_stderr = String::from_utf8_lossy(&save.stderr);
    assert!(save_stderr.contains("HotlistIo"), "stderr: {save_stderr}");
    assert!(save_stderr.contains("hint:"), "stderr: {save_stderr}");
}

#[test]
fn unrelated_one_shot_command_ignores_a_broken_ambient_hotlist() {
    let fixture = tempfile::tempdir().expect("fixture");
    let environment = fixture.path().join("environment");
    let listed = fixture.path().join("listed");
    fs::create_dir(&listed).expect("listed directory");
    fs::write(listed.join("visible.txt"), b"visible").expect("listed file");

    let hotlist = default_hotlist_path(&environment);
    fs::create_dir_all(hotlist.parent().expect("hotlist parent")).expect("hotlist parent");
    fs::write(&hotlist, "this is not valid hotlist TOML").expect("broken ambient hotlist");

    let output = isolated_cli(&environment)
        .arg("ls")
        .arg(&listed)
        .output()
        .expect("one-shot ls");
    assert!(
        output.status.success(),
        "an unrelated command must not load hotlist state; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "visible.txt\n");
}

struct InteractiveWorkspace {
    child: std::process::Child,
    input: std::process::ChildStdin,
    lines: std::sync::mpsc::Receiver<String>,
}

#[test]
fn versionless_migration_persists_ids_and_legacy_aliases_across_fresh_processes() {
    let fixture = tempfile::tempdir().expect("fixture");
    let root = fixture.path().join("root");
    fs::create_dir(&root).expect("root");
    let store = fixture.path().join("legacy.toml");
    let legacy = format!("# retain this exact rollback\n[[entry]]\nname='main'\npath='{}'\n[[entry]]\nname='old alias'\npath='{}'\n[[entry]]\nname='old remote'\npath='/remote/sftp/old/deep'\n", canonical(&root), canonical(&root));
    fs::write(&store, &legacy).expect("legacy");
    let mut pages = Vec::new();
    for n in 0..2 {
        let env = fixture.path().join(format!("env-{n}"));
        let output = run_script(
            isolated_workspace(&root, &env, Some(&store), &env.join("session.toml")),
            "query hotlist\n",
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).expect("stdout");
        pages.push(
            serde_json::from_str::<quickthorn_api::HotlistWindow>(
                stdout.trim().strip_prefix("hotlist: ").expect("page"),
            )
            .expect("typed page"),
        );
    }
    assert_eq!(pages[0], pages[1]);
    assert_eq!(pages[0].total, 3);
    assert_eq!(pages[0].entries[0].target, pages[0].entries[1].target);
    assert_ne!(pages[0].entries[0].id, pages[0].entries[1].id);
    assert_eq!(
        pages[0]
            .entries
            .iter()
            .map(|record| record.name.as_str())
            .collect::<Vec<_>>(),
        ["main", "old alias", "old remote"]
    );
    assert!(matches!(
        pages[0].entries[2].target,
        quickthorn_api::FavoriteTarget::UnresolvedLegacy { .. }
    ));
    assert_eq!(
        fs::read_to_string(fixture.path().join("legacy.toml.v1.bak")).expect("exclusive rollback"),
        legacy
    );
}

impl InteractiveWorkspace {
    fn start(mut command: Command) -> Self {
        let mut child = command.spawn().expect("workspace starts");
        let input = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (sender, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                if sender.send(line.expect("stdout line")).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            lines,
        }
    }

    fn request(&mut self, command: &str, tag: &str) -> serde_json::Value {
        writeln!(self.input, "{command}").expect("send directive");
        self.input.flush().expect("flush directive");
        let prefix = format!("{tag}: ");
        loop {
            let line = self
                .lines
                .recv_timeout(std::time::Duration::from_secs(20))
                .expect("CLI response");
            if let Some(body) = line.strip_prefix(&prefix) {
                return serde_json::from_str(body).expect("typed JSON response");
            }
        }
    }

    fn mutate(
        &mut self,
        id: &str,
        revision: &str,
        mutation: serde_json::Value,
    ) -> quickthorn_api::FavoriteMutationResult {
        let args = serde_json::json!({"expected_revision": revision, "mutation": mutation});
        serde_json::from_value(self.request(&format!("exec {id} {args}"), "favorite-mutation"))
            .expect("mutation acknowledgement")
    }

    fn page(&mut self) -> quickthorn_api::HotlistWindow {
        serde_json::from_value(self.request("query hotlist", "hotlist")).expect("page")
    }

    fn api(&mut self, query: quickthorn_api::Query) -> quickthorn_api::QueryResult {
        serde_json::from_value(self.request(
            &format!(
                "query-api {}",
                serde_json::to_string(&query).expect("query")
            ),
            "result",
        ))
        .expect("typed result")
    }

    fn snapshot(&mut self) -> quickthorn_api::WorkspaceSnapshot {
        match self.api(quickthorn_api::Query::Workspace) {
            quickthorn_api::QueryResult::Workspace(snapshot) => snapshot,
            other => panic!("workspace: {other:?}"),
        }
    }

    fn window(&mut self, tab: quickthorn_api::TabId) -> quickthorn_api::WindowResult {
        match self.api(quickthorn_api::Query::ListWindow {
            tab,
            offset: 0,
            len: 50,
        }) {
            quickthorn_api::QueryResult::Window(window) => window,
            other => panic!("window: {other:?}"),
        }
    }
}

#[test]
fn cli_folder_modes_pick_only_and_same_folder_preserve_exact_domain_state() {
    use quickthorn_api::{
        FolderOpenArgs, FolderOpenMode, FolderResolveArgs, FolderSearchSource, FolderWorkStatus,
        Query, QueryResult,
    };
    let fixture = tempfile::tempdir().expect("fixture");
    let source = fixture.path().join("source");
    let destination = fixture.path().join("destination");
    fs::create_dir(&source).expect("source");
    fs::create_dir(&destination).expect("destination");
    fs::write(source.join("marked.txt"), b"source").expect("source contents");
    fs::write(destination.join("exact.txt"), b"destination").expect("target contents");
    for (n, mode) in [
        FolderOpenMode::Current,
        FolderOpenMode::NewTab,
        FolderOpenMode::Other,
        FolderOpenMode::OtherNewTab,
    ]
    .into_iter()
    .enumerate()
    {
        let environment = fixture.path().join(format!("mode-{n}"));
        let mut cli = InteractiveWorkspace::start(isolated_workspace(
            &source,
            &environment,
            Some(&environment.join("hotlist.toml")),
            &environment.join("session.toml"),
        ));
        let context: quickthorn_api::FolderOpenContext = serde_json::from_value(cli.request(
            "exec cursor.to {\"index\":1}\nexec select.toggle\nquery folder-context left",
            "folder-context",
        ))
        .expect("capture");
        let before = cli.snapshot();
        let source_before = cli.window(context.source.tab);
        assert!(
            source_before
                .rows
                .iter()
                .any(|row| row.name == "marked.txt" && row.selected),
            "marked.txt must be the selected row"
        );
        let resolve = FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: None,
            target: None,
            path: Some("../destination".into()),
            source: FolderSearchSource::All,
            context: Some(context.clone()),
            side: None,
        };
        let picked: quickthorn_api::ResolvedFolderDestination =
            serde_json::from_value(cli.request(
                &format!(
                    "exec folders.resolve {}",
                    serde_json::to_string(&resolve).expect("resolve")
                ),
                "folder-destination",
            ))
            .expect("pick");
        assert_eq!(picked.path.as_str(), canonical(&destination));
        assert_eq!(cli.snapshot(), before);
        assert_eq!(cli.window(context.source.tab), source_before);
        let recents: quickthorn_api::FolderSearchWindow =
            serde_json::from_value(cli.request("query folders {\"source\":\"recent\"}", "folders"))
                .expect("recents");
        assert_eq!(recents.total, 0);
        let same = FolderOpenArgs {
            expected: None,
            generation: 0,
            alias_expectation: None,
            destination: FolderResolveArgs {
                project: None,
                dynamic_resolution: None,
                target: Some(quickthorn_core::favorite_local_target(
                    &quickthorn_vfs::VPath::parse(&canonical(&source)).expect("path"),
                )),
                favorite_id: None,
                path: None,
                context: None,
                source: Default::default(),
                side: None,
            },
            context: context.clone(),
            mode: FolderOpenMode::Current,
            existing_tab: None,
            intent: "same".into(),
        };
        let same_result: quickthorn_api::FolderOpenResult = serde_json::from_value(cli.request(
            &format!(
                "exec folders.open {}",
                serde_json::to_string(&same).expect("same")
            ),
            "folder-open",
        ))
        .expect("same result");
        assert_eq!(same_result.status, FolderWorkStatus::Unchanged);
        assert_eq!(cli.window(context.source.tab), source_before);
        let open = FolderOpenArgs {
            expected: None,
            generation: 0,
            alias_expectation: None,
            destination: resolve,
            context: context.clone(),
            mode,
            existing_tab: None,
            intent: "exact-open".into(),
        };
        let opened: quickthorn_api::FolderOpenResult = serde_json::from_value(cli.request(
            &format!(
                "exec folders.open {}",
                serde_json::to_string(&open).expect("open")
            ),
            "folder-open",
        ))
        .expect("opened");
        assert_eq!(opened.status, FolderWorkStatus::Opened);
        let after = cli.snapshot();
        let target = if matches!(mode, FolderOpenMode::Other | FolderOpenMode::OtherNewTab) {
            &after.right
        } else {
            &after.left
        };
        let target_tab = target
            .tabs
            .iter()
            .find(|tab| tab.tab == target.active_tab)
            .expect("active target");
        assert_eq!(
            target_tab.path.as_ref().expect("path").as_str(),
            canonical(&destination)
        );
        assert_eq!(
            cli.window(target_tab.tab)
                .rows
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            ["..", "exact.txt"]
        );
        assert_eq!(after.active_side, quickthorn_api::PaneSide::Left);
        if mode != FolderOpenMode::Current {
            assert_eq!(cli.window(context.source.tab), source_before);
        }
        assert_eq!(
            target.tabs.len(),
            if matches!(mode, FolderOpenMode::NewTab | FolderOpenMode::OtherNewTab) {
                2
            } else {
                1
            }
        );
        if matches!(mode, FolderOpenMode::Current | FolderOpenMode::Other) {
            let history: QueryResult = serde_json::from_value(cli.request(
                &format!(
                    "exec tab.activate {}\nquery-api {}",
                    serde_json::json!({"tab":target_tab.tab}),
                    serde_json::to_string(&Query::TabHistory).expect("history query")
                ),
                "result",
            ))
            .expect("history result");
            let history = match history {
                QueryResult::TabHistory(history) => history,
                other => panic!("history: {other:?}"),
            };
            assert_eq!(history.back.len(), 1);
            assert!(history.forward.is_empty());
        }
        let tabs: quickthorn_api::FolderSearchWindow = serde_json::from_value(
            cli.request("query folders {\"source\":\"open_tabs\"}", "folders"),
        )
        .expect("tabs");
        let row = tabs
            .rows
            .iter()
            .find(|row| {
                row.switch_tab
                    .as_ref()
                    .is_some_and(|tab| tab.tab == target_tab.tab)
            })
            .expect("exact tab");
        let switch = FolderOpenArgs {
            expected: None,
            generation: 0,
            alias_expectation: None,
            destination: FolderResolveArgs {
                project: None,
                dynamic_resolution: None,
                favorite_id: None,
                target: Some(row.target.clone()),
                path: None,
                source: FolderSearchSource::OpenTabs,
                context: None,
                side: None,
            },
            context: serde_json::from_value(cli.request("query folder-context", "folder-context"))
                .expect("current capture"),
            mode: FolderOpenMode::SwitchTab,
            existing_tab: row.switch_tab.clone(),
            intent: "switch".into(),
        };
        let switched: quickthorn_api::FolderOpenResult = serde_json::from_value(cli.request(
            &format!(
                "exec folders.open {}",
                serde_json::to_string(&switch).expect("switch")
            ),
            "folder-open",
        ))
        .expect("switch result");
        assert_eq!(switched.status, FolderWorkStatus::Switched);
        assert_eq!(switched.tab, Some(target_tab.tab));
    }
}

impl Drop for InteractiveWorkspace {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn cli_remote_copy_path_roundtrip_preserves_typed_identity_and_workspace_state() {
    let fixture = tempfile::tempdir().expect("fixture");
    let root = fixture.path().join("root");
    fs::create_dir(&root).expect("root");
    fs::write(root.join("marked.txt"), b"keep").expect("source file");
    let environment = fixture.path().join("environment");
    let command = isolated_workspace(
        &root,
        &environment,
        Some(&fixture.path().join("hotlist.toml")),
        &environment.join("session.toml"),
    );
    let saved = quickthorn_core::ConnectionStore::at(environment.join("stores/connections.toml"))
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Disconnected fixture".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: "2001:db8::7".into(),
            port: 2222,
            username: "reader".into(),
            remote_root: Some("/base".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("saved connection");
    let mut cli = InteractiveWorkspace::start(command);
    cli.request(
        "exec cursor.to {\"index\":1}\nexec select.toggle\nquery folder-context left",
        "folder-context",
    );
    let before = cli.snapshot();
    let marked = cli.window(before.left.active_tab);
    assert!(
        marked
            .rows
            .iter()
            .any(|row| row.name == "marked.txt" && row.selected),
        "marked.txt must be the selected row"
    );
    let attempts = || quickthorn_api::Query::ConnectionAttempts {
        query: Default::default(),
    };
    let attempts_before = cli.api(attempts());
    for relative_path in ["percent%20name", "reports#2026", "space ž?/nested"] {
        let target = quickthorn_api::FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: relative_path.into(),
        };
        let picked: quickthorn_api::ResolvedFolderDestination =
            serde_json::from_value(cli.request(
                &format!(
                    "exec folders.resolve {}",
                    serde_json::json!({"target":target})
                ),
                "folder-destination",
            ))
            .expect("typed pick");
        assert_eq!(picked.target, target);
        let reopened: quickthorn_api::ResolvedFolderDestination =
            serde_json::from_value(cli.request(
                &format!(
                    "exec folders.resolve {}",
                    serde_json::json!({"path":picked.path})
                ),
                "folder-destination",
            ))
            .expect("copied path resolves");
        assert_eq!(reopened.target, target);
        assert_eq!(cli.snapshot(), before);
        assert_eq!(cli.window(before.left.active_tab), marked);
        assert_eq!(cli.api(attempts()), attempts_before);
    }
}

/// The entry without what Quickthorn notes down in the background at its own pace.
fn saved(entry: &quickthorn_api::HotlistEntry) -> quickthorn_api::HotlistEntry {
    quickthorn_api::HotlistEntry {
        health: None,
        identity: None,
        ..entry.clone()
    }
}

#[test]
fn favorites_management_cli_uses_ids_revisions_paging_and_metadata_only_undo() {
    let fixture = tempfile::tempdir().expect("fixture");
    let root = fixture.path().join("folders");
    let a = root.join("client-a/src");
    let b = root.join("client-b/src");
    fs::create_dir_all(&a).expect("a");
    fs::create_dir_all(&b).expect("b");
    fs::write(a.join("kept.txt"), b"source contents").expect("source contents");
    fs::write(b.join("kept.txt"), b"destination contents").expect("destination contents");
    let environment = fixture.path().join("env");
    let store = fixture.path().join("hotlist.toml");
    let mut cli = InteractiveWorkspace::start(isolated_workspace(
        &a,
        &environment,
        Some(&store),
        &environment.join("session.toml"),
    ));
    let first: quickthorn_api::FavoriteMutationResult =
        serde_json::from_value(cli.request("exec hotlist.add", "favorite-mutation"))
            .expect("first result");
    let record = quickthorn_api::FavoriteRecord {
        id: String::new(),
        name: "src".into(),
        place: quickthorn_api::FavoritePlace::Folder(
            quickthorn_core::favorite_local_target(
                &quickthorn_vfs::VPath::parse(&canonical(&b)).expect("path"),
            )
            .into(),
        ),
        group_id: None,
        alias: None,
        quick_key: None,
    };
    let second: quickthorn_api::FavoriteMutationResult = serde_json::from_value(cli.request(
        &format!(
            "exec hotlist.add {}",
            serde_json::json!({"record": record, "expected_revision": first.revision})
        ),
        "favorite-mutation",
    ))
    .expect("second result");
    let page = cli.page();
    assert_eq!(page.total, 2);
    assert_ne!(first.record_id, second.record_id);
    assert_eq!(
        page.entries
            .iter()
            .map(|record| record.name.as_str())
            .collect::<Vec<_>>(),
        ["src", "src"]
    );
    let ambiguous = cli.request("exec-refused hotlist.go {\"name\":\"src\"}", "refused");
    assert!(ambiguous["error"]
        .as_str()
        .expect("typed cause")
        .contains("FavoriteAmbiguous"));
    let group = cli.mutate(
        "hotlist.group_save",
        &page.revision,
        serde_json::json!({"kind":"save_group", "group":{"id":"", "name":"Work"}}),
    );
    let grouped = cli.page();
    let mut edited = quickthorn_core::FavoriteStore::at(&store)
        .load()
        .expect("saved records")
        .entries()[0]
        .clone();
    edited.name = "Backend".into();
    edited.alias = Some("BE".into());
    edited.quick_key = Some(2);
    edited.group_id = Some(grouped.groups[0].id.clone());
    let edit = cli.mutate(
        "hotlist.edit",
        &group.revision,
        serde_json::json!({"kind":"edit", "record":edited}),
    );
    let changed = cli.page();
    assert_eq!(
        changed.entries[0].id,
        first.record_id.as_deref().expect("id")
    );
    assert_eq!(changed.entries[0].target, page.entries[0].target);
    assert_eq!(changed.entries[0].alias.as_deref(), Some("BE"));
    assert_eq!(changed.entries[0].quick_key, Some(2));
    let stale = cli.request(&format!("exec-refused hotlist.remove {}", serde_json::json!({"expected_revision":page.revision,"mutation":{"kind":"remove","id":edited.id}})), "refused");
    assert!(stale["error"]
        .as_str()
        .expect("cause")
        .contains("FavoriteConflict"));
    let reordered = cli.mutate(
        "hotlist.reorder",
        &edit.revision,
        serde_json::json!({"kind":"reorder","id":second.record_id,"before":first.record_id}),
    );
    let one = cli.request(
        &format!(
            "query hotlist {}",
            serde_json::json!({"offset":1,"len":1,"expected_revision":reordered.revision})
        ),
        "hotlist",
    );
    let one: quickthorn_api::HotlistWindow = serde_json::from_value(one).expect("bounded page");
    assert_eq!(one.entries.len(), 1);
    assert_eq!(one.total, 2);
    assert_eq!(one.entries[0].name, "Backend");
    let removed = cli.mutate(
        "hotlist.remove",
        &reordered.revision,
        serde_json::json!({"kind":"remove","id":first.record_id}),
    );
    assert_eq!(cli.page().total, 1);
    let undo = cli.mutate(
        "hotlist.undo",
        &removed.revision,
        serde_json::json!({"kind":"undo","token":removed.undo_token.expect("undo token")}),
    );
    let restored = cli.page();
    assert_eq!(saved(&restored.entries[1]), saved(&one.entries[0]));
    let ungrouped = cli.mutate(
        "hotlist.group_remove",
        &undo.revision,
        serde_json::json!({"kind":"remove_group","id":grouped.groups[0].id}),
    );
    let final_page = cli.page();
    assert_eq!(final_page.revision, ungrouped.revision);
    assert!(final_page.groups.is_empty());
    assert!(final_page
        .entries
        .iter()
        .all(|record| record.group_id.is_none()));
    let conflict = cli.request(
        &format!(
            "exec-refused hotlist.go {}",
            serde_json::json!({"id":first.record_id,"name":"different"})
        ),
        "refused",
    );
    assert!(conflict["error"]
        .as_str()
        .expect("cause")
        .contains("FavoriteValidation"));
    drop(cli);
    let restarted = run_script(
        isolated_workspace(
            &root,
            &fixture.path().join("fresh-env"),
            Some(&store),
            &fixture.path().join("fresh-session.toml"),
        ),
        "query hotlist\n",
    );
    assert!(
        restarted.status.success(),
        "{}",
        String::from_utf8_lossy(&restarted.stderr)
    );
    let stdout = String::from_utf8(restarted.stdout).expect("stdout");
    let reloaded: quickthorn_api::HotlistWindow =
        serde_json::from_str(stdout.trim().strip_prefix("hotlist: ").expect("record"))
            .expect("page");
    assert_eq!(
        (&reloaded.revision, reloaded.total, &reloaded.groups),
        (&final_page.revision, final_page.total, &final_page.groups)
    );
    assert_eq!(
        reloaded.entries.iter().map(saved).collect::<Vec<_>>(),
        final_page.entries.iter().map(saved).collect::<Vec<_>>()
    );
    assert_eq!(
        fs::read(a.join("kept.txt")).expect("source unchanged"),
        b"source contents"
    );
    assert_eq!(
        fs::read(b.join("kept.txt")).expect("destination unchanged"),
        b"destination contents"
    );
}

#[test]
fn folder_search_cli_pages_full_collection_filters_and_clears_disables_recents() {
    let fixture = tempfile::tempdir().expect("fixture");
    let root = fixture.path().join("root");
    let other = root.join("other");
    fs::create_dir_all(&other).expect("folders");
    let store = fixture.path().join("hotlist.toml");
    let mut document = String::from("version=2\nrevision=0\n");
    for n in 0..1000 {
        document.push_str(&format!("[[favorite]]\nid='favorite-{n}'\nname='src'\n[favorite.target]\nkind='local'\nsegments=[{{kind='text',value='client-{n}'}},{{kind='text',value='src'}}]\n"));
    }
    fs::write(&store, document).expect("collection");
    let environment = fixture.path().join("env");
    let mut cli = InteractiveWorkspace::start(isolated_workspace(
        &root,
        &environment,
        Some(&store),
        &environment.join("session.toml"),
    ));
    let first: quickthorn_api::FolderSearchWindow =
        serde_json::from_value(cli.request("query folders {\"source\":\"favorites\"}", "folders"))
            .expect("first");
    assert_eq!(first.total, 1000);
    assert_eq!(first.rows.len(), 50);
    assert!(first.more);
    let next: quickthorn_api::FolderSearchWindow = serde_json::from_value(cli.request(&format!("query folders {}", serde_json::json!({"source":"favorites","offset":950,"len":50,"expected_revision":first.revision})), "folders")).expect("last page");
    assert_eq!(next.rows[0].id, "favorite-950");
    assert_eq!(next.rows[49].id, "favorite-999");
    let found: quickthorn_api::FolderSearchWindow = serde_json::from_value(
        cli.request("query folders {\"text\":\"client-999 src\"}", "folders"),
    )
    .expect("match outside first page");
    assert_eq!(found.total, 1);
    assert_eq!(found.rows[0].target, next.rows[49].target);
    let tabs: quickthorn_api::FolderSearchWindow =
        serde_json::from_value(cli.request("query folders {\"source\":\"open_tabs\"}", "folders"))
            .expect("tab identities");
    assert_eq!(tabs.total, 2);
    assert_ne!(tabs.rows[0].switch_tab, tabs.rows[1].switch_tab);
    let empty: quickthorn_api::FolderSearchWindow =
        serde_json::from_value(cli.request("query folders {\"source\":\"recent\"}", "folders"))
            .expect("fresh session");
    assert_eq!(empty.total, 0);
    let script = format!(
        "navigate {}\nquery folders {{\"source\":\"recent\"}}",
        serde_json::to_string(&canonical(&other)).expect("path")
    );
    let visited: quickthorn_api::FolderSearchWindow =
        serde_json::from_value(cli.request(&script, "folders")).expect("visited empty folder");
    assert_eq!(visited.total, 1);
    assert_eq!(visited.rows[0].path.as_str(), canonical(&other));
    let cleared: quickthorn_api::FolderSearchWindow = serde_json::from_value(cli.request(
        "exec folders.recent_clear\nquery folders {\"source\":\"recent\"}",
        "folders",
    ))
    .expect("clear");
    assert_eq!(cleared.total, 0);
    let settings_path = environment.join("stores/settings.toml");
    let disabled: quickthorn_api::FolderSearchWindow = serde_json::from_value(cli.request(&format!("command {{\"UpdateSettings\":{{\"record_recent_folders\":false}}}}\nnavigate {}\nquery folders {{\"source\":\"recent\"}}", serde_json::to_string(&canonical(&root)).expect("path")), "folders")).expect("disabled");
    assert_eq!(disabled.total, 0);
    assert!(
        !quickthorn_core::SettingsStore::at(&settings_path)
            .load()
            .expect("typed setting")
            .navigation
            .record_recent_folders
    );
    assert_eq!(
        cli.page().total,
        1000,
        "recent actions do not edit favorites"
    );
    drop(cli);
    let fresh_environment = fixture.path().join("fresh");
    let restarted = run_script(
        isolated_workspace(
            &root,
            &fresh_environment,
            Some(&store),
            &fresh_environment.join("session.toml"),
        ),
        "query folders {\"source\":\"recent\"}\n",
    );
    assert!(
        restarted.status.success(),
        "{}",
        String::from_utf8_lossy(&restarted.stderr)
    );
    let stdout = String::from_utf8(restarted.stdout).expect("stdout");
    let fresh: quickthorn_api::FolderSearchWindow =
        serde_json::from_str(stdout.trim().strip_prefix("folders: ").expect("record"))
            .expect("typed page");
    assert_eq!(fresh.total, 0, "activity is never restored from disk");
}

#[test]
fn cli_completion_cancel_and_invalid_paths_preserve_panes_tabs_and_marks() {
    let fixture = tempfile::tempdir().expect("fixture");
    let root = fixture.path().join("root");
    fs::create_dir_all(root.join("completion-child")).expect("directories");
    fs::write(root.join("marked.txt"), b"keep").expect("file");
    let environment = fixture.path().join("env");
    let mut cli = InteractiveWorkspace::start(isolated_workspace(
        &root,
        &environment,
        Some(&fixture.path().join("hotlist.toml")),
        &environment.join("session.toml"),
    ));
    let context: quickthorn_api::FolderOpenContext = serde_json::from_value(cli.request(
        "exec cursor.first\nexec select.toggle\nquery folder-context left",
        "folder-context",
    ))
    .expect("capture");
    let before = cli.snapshot();
    let marked = cli.window(before.left.active_tab);
    let request = serde_json::json!({"intent":"local-completion","generation":1,"text":format!("{}/",canonical(&root)), "context":context, "len":50});
    let pending: quickthorn_api::FolderCompletionWindow = serde_json::from_value(cli.request(
        &format!("exec-nowait folders.complete {request}"),
        "folder-completion",
    ))
    .expect("completion receipt");
    assert_eq!(pending.status, quickthorn_api::FolderWorkStatus::Pending);
    let cancelled = cli.api(quickthorn_api::Query::FolderCompletion {
        intent: "local-completion".into(),
        generation: 1,
    });
    // Query may observe finished work; cancellation is still a valid request and
    // never navigates or creates tabs, regardless of this publication race.
    let _ = cancelled;
    let result = cli.request(
        "exec folders.cancel {\"intent\":\"local-completion\"}\nquery-api \"Workspace\"",
        "result",
    );
    assert_eq!(
        serde_json::from_value::<quickthorn_api::QueryResult>(result).expect("snapshot"),
        quickthorn_api::QueryResult::Workspace(before.clone())
    );
    let invalid = serde_json::json!({"intent":"missing-folder","context":context,"mode":"other_new_tab","destination":{"path":root.join("missing").to_string_lossy()}});
    let refused = cli.request(&format!("exec-refused folders.open {invalid}"), "refused");
    assert!(
        refused["error"]
            .as_str()
            .expect("typed error")
            .contains("Vfs"),
        "{refused}"
    );
    assert_eq!(cli.snapshot(), before);
    assert_eq!(cli.window(before.left.active_tab), marked);
}

#[test]
fn saved_remote_favorite_reopens_deep_contents_in_a_fresh_cli_under_a_changed_mount() {
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    let tree = [(
        "base",
        FixtureNode::Dir(&[
            (
                "deep",
                FixtureNode::Dir(&[("exact-marker", FixtureNode::File(b"deep"))]),
            ),
            ("root-marker", FixtureNode::File(b"root")),
        ]),
    )];
    let first_server = FixtureServer::start(&tree);
    let second_server = FixtureServer::start(&tree);
    let fixture = tempfile::tempdir().expect("fixture");
    let root = fixture.path().join("root");
    fs::create_dir(&root).expect("root");
    fs::write(root.join("marked.txt"), b"source").expect("source file");
    let environment = fixture.path().join("env");
    let stores = environment.join("stores");
    fs::create_dir_all(&stores).expect("stores");
    let saved = quickthorn_core::ConnectionStore::at(stores.join("connections.toml"))
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Vault".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: first_server.addr().ip().to_string(),
            port: first_server.addr().port(),
            username: FIXTURE_USER.into(),
            remote_root: Some("/base".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("saved connection");
    let hotlist = fixture.path().join("hotlist.toml");
    let mut favorite_id = String::new();
    let mut previous_mount = String::new();
    for (process, server) in [&first_server, &second_server].into_iter().enumerate() {
        let mut command = isolated_workspace(
            &root,
            &environment,
            Some(&hotlist),
            &environment.join(format!("session-{process}.toml")),
        );
        command
            .arg("--sftp-host")
            .arg(server.addr().ip().to_string())
            .arg("--sftp-port")
            .arg(server.addr().port().to_string())
            .arg("--sftp-user")
            .arg(FIXTURE_USER)
            .arg("--sftp-password")
            .arg(FIXTURE_PASS)
            .arg("--sftp-insecure-accept-any-host-key");
        let mut cli = InteractiveWorkspace::start(command);
        if process == 0 {
            let receipt: quickthorn_api::FavoriteMutationResult = serde_json::from_value(cli.request(&format!("exec hotlist.add {}", serde_json::json!({"record":{"id":"","name":"Deep","target":{"kind":"saved_connection","connection_id":saved.id,"relative_path":"deep"}}})), "favorite-mutation")).expect("favorite");
            favorite_id = receipt.record_id.expect("favorite ID");
        }
        assert_eq!(cli.page().entries[0].id, favorite_id);
        let context: quickthorn_api::FolderOpenContext = serde_json::from_value(cli.request(
            "exec cursor.first\nexec select.toggle\nquery folder-context left",
            "folder-context",
        ))
        .expect("capture");
        let source = cli.snapshot();
        let window = cli.window(source.left.active_tab);
        let result: quickthorn_api::FolderOpenResult = serde_json::from_value(cli.request(&format!("exec folders.open {}", serde_json::json!({"intent":format!("fresh-{process}"),"context":context,"mode":"other_new_tab","destination":{"favorite_id":favorite_id}})), "folder-open")).expect("open");
        assert_eq!(result.status, quickthorn_api::FolderWorkStatus::Opened);
        let after = cli.snapshot();
        let remote = after
            .right
            .tabs
            .iter()
            .find(|tab| tab.tab == after.right.active_tab)
            .expect("remote");
        let actual = cli.window(remote.tab);
        assert_eq!(
            actual
                .rows
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            ["..", "exact-marker"]
        );
        assert_eq!(after.left, source.left);
        assert_eq!(after.active_side, quickthorn_api::PaneSide::Left);
        assert_eq!(cli.window(source.left.active_tab), window);
        if process == 0 {
            previous_mount = remote
                .path
                .as_ref()
                .expect("runtime path")
                .as_str()
                .to_owned();
            let updated = cli.request(&format!("exec connections.update {}\nquery-api \"Workspace\"", serde_json::json!({"id":saved.id,"port":second_server.addr().port(),"nickname":"Renamed Vault"})), "result");
            assert_eq!(
                serde_json::from_value::<quickthorn_api::QueryResult>(updated)
                    .expect("updated snapshot"),
                quickthorn_api::QueryResult::Workspace(after)
            );
        } else {
            assert_ne!(
                remote.path.as_ref().expect("runtime path").as_str(),
                previous_mount,
                "the new endpoint mounts at a different runtime route"
            );
            assert_eq!(
                cli.page().entries[0].target,
                quickthorn_api::FavoriteTarget::SavedConnection {
                    connection_id: saved.id.clone(),
                    relative_path: "deep".into()
                }
            );
        }
    }
}
