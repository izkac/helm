use super::{svn_changes::SvnChanges, Workspace};
use crate::command::PaneSide;
use quickthorn_api::{SvnChangesPage, SvnServerCheckState};
use quickthorn_vcs::svn::{Change, Error, RepositoryStatus, ServerCheck, Status};
use quickthorn_vfs::{LocalProvider, MountTable, VPath};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const FILE: &str = "external/changed file.txt";
const OTHER: &str = "other.txt";
const OWNER: &str = "Fixture owner";
static SCANS: AtomicUsize = AtomicUsize::new(0);
static SERVER: AtomicUsize = AtomicUsize::new(0);
static RELEASE_SCAN: AtomicBool = AtomicBool::new(false);
static RELEASE_SERVER: AtomicBool = AtomicBool::new(false);

fn path(path: &str) -> VPath {
    VPath::parse(path).unwrap()
}

fn fixture() -> (tempfile::TempDir, Workspace) {
    let dir = tempfile::tempdir().unwrap();
    for folder in ["nested", "external"] {
        std::fs::create_dir(dir.path().join(folder)).unwrap();
    }
    for file in [FILE, OTHER, "external/a-first.txt"] {
        std::fs::write(dir.path().join(file), "").unwrap();
    }
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(LocalProvider::new(dir.path().into())),
    );
    let workspace = Workspace::new(mounts, path("/nested"), path("/")).unwrap();
    (dir, workspace)
}

fn attach_settings(ws: &mut Workspace, dir: &Path) -> crate::SettingsStore {
    let store = crate::SettingsStore::at(dir.join("settings.toml"));
    store.save(&crate::Settings::default()).unwrap();
    ws.set_settings_store(store.clone());
    store
}

fn discover(path: &Path, _: &AtomicBool) -> Result<PathBuf, Error> {
    let root = if path.ends_with("nested") {
        path.parent().unwrap()
    } else {
        path
    };
    Ok(root.canonicalize()?)
}

fn change(root: &Path, file: &str) -> Change {
    Change {
        path: file.into(),
        working_copy_root: if file == FILE {
            root.join("external")
        } else {
            root.into()
        },
        item: "modified".into(),
        props: "none".into(),
        tree_conflicted: false,
        switched: false,
        external: false,
        wc_locked: false,
        local_lock: false,
        revision: None,
        repository: None,
    }
}

fn wait_until<T>(mut next: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(value) = next() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "SVN worker did not reach expected state"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn scan(root: &Path, _: &AtomicBool) -> io::Result<Status> {
    let launch = SCANS.fetch_add(1, SeqCst);
    let files = match launch {
        0 => &[FILE, OTHER][..],
        1 => {
            wait_until(|| RELEASE_SCAN.load(SeqCst).then_some(()));
            &["superseded.txt"]
        }
        _ => &[OTHER],
    };
    Ok(Status {
        working_copy_root: root.into(),
        repository_url: "file:///fixture".into(),
        revision_range: 1..=1,
        changes: files.iter().map(|file| change(root, file)).collect(),
        partial: false,
    })
}

fn server(root: &Path, cancel: &AtomicBool) -> Result<ServerCheck, Error> {
    match SERVER.fetch_add(1, SeqCst) {
        0 => {
            let mut matching = change(root, FILE);
            matching.repository = Some(RepositoryStatus {
                item: "modified".into(),
                props: "none".into(),
                lock_owner: Some(OWNER.into()),
            });
            let mut wrong_root = change(root, FILE);
            wrong_root.working_copy_root = root.into();
            wrong_root.repository = Some(RepositoryStatus {
                item: "modified".into(),
                props: "none".into(),
                lock_owner: Some("Other working copy".into()),
            });
            Ok(ServerCheck {
                checked_at: SystemTime::now(),
                changes: vec![matching, wrong_root],
                partial: false,
            })
        }
        1 => Err(Error::AuthenticationFailed("fixture auth failure".into())),
        _ => {
            wait_until(|| (cancel.load(SeqCst) || RELEASE_SERVER.load(SeqCst)).then_some(()));
            Err(Error::Server("server result from older scan".into()))
        }
    }
}

fn settled(ws: &mut Workspace, offset: usize, limit: usize) -> SvnChangesPage {
    wait_until(|| {
        let page = ws.svn_changes_page(offset, limit);
        match page {
            SvnChangesPage::Ready {
                refreshing: false, ..
            } => Some(page),
            SvnChangesPage::Pending | SvnChangesPage::Ready { .. } => None,
            _ => panic!("unexpected SVN page: {page:?}"),
        }
    })
}

#[test]
fn svn_server_check_pages_server_only_rows_and_invalidates_old_jumps() {
    const REMOTE: &str = "remote-only.txt";

    fn scan(root: &Path, _: &AtomicBool) -> io::Result<Status> {
        Ok(Status {
            working_copy_root: root.into(),
            repository_url: "file:///fixture".into(),
            revision_range: 1..=1,
            changes: Vec::new(),
            partial: false,
        })
    }

    fn check(root: &Path, _: &AtomicBool) -> Result<ServerCheck, Error> {
        let rows = [
            (REMOTE, "none", "none", Some(OWNER)),
            (FILE, "normal", "modified", None),
        ];
        Ok(ServerCheck {
            checked_at: SystemTime::now(),
            changes: rows
                .into_iter()
                .map(|(file, local, remote, owner)| Change {
                    item: local.into(),
                    repository: Some(RepositoryStatus {
                        item: remote.into(),
                        props: "none".into(),
                        lock_owner: owner.map(str::to_owned),
                    }),
                    ..change(root, file)
                })
                .collect(),
            partial: true,
        })
    }

    let (dir, mut ws) = fixture();
    attach_settings(&mut ws, dir.path());
    ws.svn_changes = SvnChanges::new(discover, scan, check, || true);
    ws.set_svn_enabled(true).unwrap();
    ws.open_svn_changes(PaneSide::Left).unwrap();
    let SvnChangesPage::Ready {
        generation: local,
        total: 0,
        ..
    } = settled(&mut ws, 0, 1)
    else {
        unreachable!();
    };
    ws.check_svn_server().unwrap();
    let SvnChangesPage::Ready {
        generation,
        total,
        rows,
        partial,
        ..
    } = settled(&mut ws, 0, 1)
    else {
        unreachable!();
    };
    assert_eq!(total, 2);
    assert!(partial);
    assert_ne!(generation, local);
    assert_eq!(Path::new(&rows[0].path), Path::new(FILE));
    assert_eq!(rows[0].content, "normal");
    assert_eq!(rows[0].properties, "none");
    assert_eq!(rows[0].out_of_date, Some(true));
    assert!(rows[0].external_root.is_some());
    assert!(rows[0].can_jump);
    assert!(ws.jump_svn_change(local, 0).is_err());
    ws.jump_svn_change(generation, 0).unwrap();

    let SvnChangesPage::Ready {
        generation: next,
        rows,
        ..
    } = settled(&mut ws, 1, 1)
    else {
        unreachable!();
    };
    assert_eq!(generation, next);
    assert_eq!(rows[0].path, REMOTE);
    assert_eq!(rows[0].content, "none");
    assert_eq!(rows[0].properties, "none");
    assert_eq!(rows[0].out_of_date, Some(false));
    assert_eq!(rows[0].server_lock_owner.as_deref(), Some(OWNER));
    assert!(!rows[0].can_jump);
    assert!(ws.jump_svn_change(generation, 1).is_err());
    ws.refresh_svn_changes().unwrap();
    assert!(matches!(
        settled(&mut ws, 0, 1),
        SvnChangesPage::Ready {
            total: 0,
            partial: false,
            server_check: SvnServerCheckState::NotRun,
            ..
        }
    ));
}

#[test]
fn svn_can_jump_only_to_existing_regular_files() {
    const INCOMPLETE: &str = "incomplete.txt";

    fn scan(root: &Path, _: &AtomicBool) -> io::Result<Status> {
        Ok(Status {
            working_copy_root: root.into(),
            repository_url: "file:///fixture".into(),
            revision_range: 1..=1,
            changes: vec![
                Change {
                    item: "incomplete".into(),
                    ..change(root, INCOMPLETE)
                },
                Change {
                    item: "normal".into(),
                    props: "modified".into(),
                    ..change(root, "external")
                },
                Change {
                    item: "normal".into(),
                    switched: true,
                    ..change(root, "nested")
                },
                change(root, OTHER),
            ],
            partial: false,
        })
    }

    let (dir, mut ws) = fixture();
    std::fs::write(dir.path().join(INCOMPLETE), "").unwrap();
    attach_settings(&mut ws, dir.path());
    ws.svn_changes = SvnChanges::new(discover, scan, server, || true);
    ws.set_svn_enabled(true).unwrap();
    ws.open_svn_changes(PaneSide::Left).unwrap();
    let SvnChangesPage::Ready {
        generation, rows, ..
    } = settled(&mut ws, 0, 4)
    else {
        unreachable!();
    };
    assert_eq!(rows.len(), 4);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row.can_jump, row.path == OTHER, "{row:?}");
        assert_eq!(ws.jump_svn_change(generation, index).is_ok(), row.can_jump);
    }
}

#[test]
fn svn_failed_server_rechecks_keep_the_previous_rows() {
    static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);

    fn scan(root: &Path, _: &AtomicBool) -> io::Result<Status> {
        Ok(Status {
            working_copy_root: root.into(),
            repository_url: "file:///fixture".into(),
            revision_range: 1..=1,
            changes: vec![change(root, FILE)],
            partial: false,
        })
    }

    fn check(root: &Path, _: &AtomicBool) -> Result<ServerCheck, Error> {
        match ATTEMPTS.fetch_add(1, SeqCst) {
            0 => Ok(ServerCheck {
                checked_at: SystemTime::now(),
                changes: vec![Change {
                    repository: Some(RepositoryStatus {
                        item: "modified".into(),
                        props: "none".into(),
                        lock_owner: Some(OWNER.into()),
                    }),
                    ..change(root, FILE)
                }],
                partial: true,
            }),
            1 => Err(Error::AuthenticationFailed("fixture credentials".into())),
            _ => Err(Error::Server("fixture connection".into())),
        }
    }

    let (dir, mut ws) = fixture();
    attach_settings(&mut ws, dir.path());
    ws.svn_changes = SvnChanges::new(discover, scan, check, || true);
    ws.set_svn_enabled(true).unwrap();
    ws.open_svn_changes(PaneSide::Left).unwrap();
    settled(&mut ws, 0, 1);
    ws.check_svn_server().unwrap();
    let SvnChangesPage::Ready {
        generation,
        rows: checked,
        server_check: SvnServerCheckState::Done { checked_at },
        ..
    } = settled(&mut ws, 0, 1)
    else {
        unreachable!();
    };
    assert_eq!(checked[0].server_lock_owner.as_deref(), Some(OWNER));
    for auth in [true, false] {
        ws.check_svn_server().unwrap();
        let SvnChangesPage::Ready {
            generation: current,
            rows,
            server_check,
            partial,
            previous_server_check_at,
            ..
        } = settled(&mut ws, 0, 1)
        else {
            unreachable!();
        };
        assert_eq!(rows, checked);
        assert_eq!(current, generation);
        assert_eq!(previous_server_check_at, Some(checked_at));
        assert!(partial);
        assert!(match server_check {
            SvnServerCheckState::AuthenticationFailed(message) =>
                auth && message.contains("fixture credentials"),
            SvnServerCheckState::Failed(message) => !auth && message.contains("fixture connection"),
            _ => false,
        });
    }
}

#[test]
fn svn_missing_and_scheduled_deleted_files_are_not_jump_targets() {
    const ABSENT: [(&str, &str); 2] = [("deleted.txt", "deleted"), ("missing.txt", "missing")];

    fn scan(root: &Path, _: &AtomicBool) -> io::Result<Status> {
        let changes = ABSENT
            .into_iter()
            .map(|(file, state)| Change {
                item: state.into(),
                ..change(root, file)
            })
            .collect();
        Ok(Status {
            working_copy_root: root.into(),
            repository_url: "file:///fixture".into(),
            revision_range: 1..=1,
            changes,
            partial: false,
        })
    }

    let (dir, mut ws) = fixture();
    attach_settings(&mut ws, dir.path());
    ws.svn_changes = SvnChanges::new(discover, scan, server, || true);
    ws.set_svn_enabled(true).unwrap();
    ws.open_svn_changes(PaneSide::Left).unwrap();
    let SvnChangesPage::Ready {
        generation, rows, ..
    } = settled(&mut ws, 0, ABSENT.len())
    else {
        unreachable!();
    };
    assert_eq!(rows.len(), ABSENT.len());
    for (index, row) in rows.iter().enumerate() {
        assert!(ws.jump_svn_change(generation, index).is_err());
        assert!(!row.can_jump, "{} is absent from disk", row.path);
    }
}

#[test]
fn svn_workspace_shares_pages_and_rejects_superseded_scans() {
    let (dir, mut ws) = fixture();
    attach_settings(&mut ws, dir.path());
    ws.svn_changes = SvnChanges::new(discover, scan, server, || true);
    ws.set_svn_enabled(true).unwrap();
    ws.open_svn_changes(PaneSide::Left).unwrap();
    let files = [FILE, OTHER];
    for (offset, file) in files.iter().enumerate() {
        let SvnChangesPage::Ready { total, rows, .. } = settled(&mut ws, offset, 1) else {
            unreachable!();
        };
        assert_eq!(total, files.len());
        assert_eq!(Path::new(&rows[0].path), Path::new(file));
    }
    ws.open_svn_changes(PaneSide::Right).unwrap();
    let SvnChangesPage::Ready { generation, .. } = settled(&mut ws, 0, 0) else {
        unreachable!();
    };
    let initial_launches = [dir.path()].len();
    assert_eq!(SCANS.load(SeqCst), initial_launches);
    assert_eq!(SERVER.load(SeqCst), 0);

    ws.jump_svn_change(generation, 0).unwrap();
    assert_eq!(
        ws.column(PaneSide::Right).active().file().unwrap().path(),
        &path("/external")
    );
    let owner = ws.column(PaneSide::Right).active().file().unwrap();
    let focused = owner.session().entry(owner.cursor().unwrap()).unwrap();
    assert_eq!(
        Some(focused.name.as_str()),
        Path::new(FILE).file_name().and_then(|name| name.to_str())
    );
    assert_eq!(
        ws.column(PaneSide::Left).active().file().unwrap().path(),
        &path("/nested")
    );
    std::fs::remove_file(dir.path().join(FILE)).unwrap();
    assert!(ws.jump_svn_change(generation, 0).is_err());

    ws.check_svn_server().unwrap();
    let SvnChangesPage::Ready {
        rows, server_check, ..
    } = settled(&mut ws, 0, files.len() + 1)
    else {
        unreachable!();
    };
    assert!(matches!(server_check, SvnServerCheckState::Done { .. }));
    assert_eq!(rows.len(), files.len() + 1);
    assert_eq!(
        rows[0].server_lock_owner.as_deref(),
        Some("Other working copy")
    );
    assert!(rows[0].external_root.is_none());
    assert_eq!(rows[0].content, "normal");
    assert_eq!(rows[1].server_lock_owner.as_deref(), Some(OWNER));
    assert!(rows[1].external_root.is_some());
    assert_eq!(rows[1].content, "modified");
    assert_eq!(rows[1].out_of_date, Some(true));
    assert_eq!(rows[2].out_of_date, None);

    ws.check_svn_server().unwrap();
    assert!(matches!(
        settled(&mut ws, 0, 0),
        SvnChangesPage::Ready {
            server_check: SvnServerCheckState::AuthenticationFailed(_),
            ..
        }
    ));
    ws.check_svn_server().unwrap();
    ws.refresh_svn_changes().unwrap();
    wait_until(|| (SCANS.load(SeqCst) > initial_launches).then_some(()));
    let requests = ["refresh pressed", "refresh pressed again"];
    for _ in requests {
        ws.refresh_svn_changes().unwrap();
    }
    assert!(matches!(
        ws.svn_changes_page(0, files.len()),
        SvnChangesPage::Ready {
            refreshing: true, server_check: SvnServerCheckState::NotRun, rows, ..
        } if rows.len() == files.len() && rows.iter().all(|row| row.server_lock_owner.is_none())
    ));
    assert!(ws.jump_svn_change(generation, 0).is_err());
    RELEASE_SCAN.store(true, SeqCst);
    RELEASE_SERVER.store(true, SeqCst);
    assert!(matches!(
        settled(&mut ws, 0, files.len()),
        SvnChangesPage::Ready {
            generation: current, server_check: SvnServerCheckState::NotRun, rows, ..
        } if current != generation && rows.len() == 1 && rows[0].path == OTHER
    ));
    assert_eq!(SCANS.load(SeqCst), initial_launches + requests.len());
}

#[test]
fn svn_settings_load_legacy_files_and_persist_independently() {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::SettingsStore::at(dir.path().join("settings.toml"));
    std::fs::write(store.path(), "version = 1\n[vcs]\ngit = true\n").unwrap();
    let mut settings = store.load().unwrap();
    assert!(settings.vcs.git);
    assert!(!settings.vcs.svn);

    settings.vcs.svn = true;
    store.save(&settings).unwrap();
    assert_eq!(store.load().unwrap().vcs, settings.vcs);
}

#[test]
fn svn_settings_disable_cancels_scan_and_server_and_guards_all_actions() {
    static SCAN_STARTED: AtomicBool = AtomicBool::new(false);
    static SCAN_CANCELLED: AtomicBool = AtomicBool::new(false);
    static SCAN_LAUNCHES: AtomicUsize = AtomicUsize::new(0);
    static SERVER_STARTED: AtomicBool = AtomicBool::new(false);
    static SERVER_CANCELLED: AtomicBool = AtomicBool::new(false);

    fn scan(root: &Path, cancel: &AtomicBool) -> io::Result<Status> {
        if SCAN_LAUNCHES.fetch_add(1, SeqCst) == 0 {
            SCAN_STARTED.store(true, SeqCst);
            wait_until(|| cancel.load(SeqCst).then_some(()));
            SCAN_CANCELLED.store(true, SeqCst);
        }
        Ok(Status {
            working_copy_root: root.into(),
            repository_url: "file:///fixture".into(),
            revision_range: 1..=1,
            changes: vec![change(root, FILE)],
            partial: false,
        })
    }

    fn server(_: &Path, cancel: &AtomicBool) -> Result<ServerCheck, Error> {
        SERVER_STARTED.store(true, SeqCst);
        wait_until(|| cancel.load(SeqCst).then_some(()));
        SERVER_CANCELLED.store(true, SeqCst);
        Ok(ServerCheck {
            checked_at: SystemTime::now(),
            changes: Vec::new(),
            partial: false,
        })
    }

    let (dir, mut ws) = fixture();
    let store = attach_settings(&mut ws, dir.path());
    ws.svn_changes = SvnChanges::new(discover, scan, server, || true);
    let mut initial = store.load().unwrap();
    initial.vcs.git = true;
    store.save(&initial).unwrap();

    let disabled = |ws: &mut Workspace| {
        for result in [
            ws.open_svn_changes(PaneSide::Left),
            ws.refresh_svn_changes(),
            ws.jump_svn_change(1, 0),
            ws.check_svn_server(),
        ] {
            assert!(matches!(
                result,
                Err(crate::CoreError::InvalidArguments { message, .. })
                    if message == "SVN integration is disabled"
            ));
        }
        assert_eq!(ws.svn_changes_page(0, 1), SvnChangesPage::Disabled);
        assert_eq!(ws.svn_settings(), (true, false));
    };
    disabled(&mut ws);
    assert_eq!(SCAN_LAUNCHES.load(SeqCst), 0);

    ws.set_svn_enabled(true).unwrap();
    assert!(store.load().unwrap().vcs.git);
    ws.open_svn_changes(PaneSide::Left).unwrap();
    wait_until(|| {
        ws.svn_changes_page(0, 1);
        SCAN_STARTED.load(SeqCst).then_some(())
    });
    ws.set_svn_enabled(false).unwrap();
    wait_until(|| SCAN_CANCELLED.load(SeqCst).then_some(()));
    disabled(&mut ws);
    assert!(store.load().unwrap().vcs.git);

    ws.set_svn_enabled(true).unwrap();
    assert_eq!(ws.svn_changes_page(0, 1), SvnChangesPage::Closed);
    ws.set_git_enabled(false).unwrap();
    assert_eq!(ws.svn_settings(), (true, true));
    ws.open_svn_changes(PaneSide::Left).unwrap();
    settled(&mut ws, 0, 0);
    assert_eq!(SCAN_LAUNCHES.load(SeqCst), ["cancelled", "fresh"].len());
    ws.check_svn_server().unwrap();
    wait_until(|| SERVER_STARTED.load(SeqCst).then_some(()));
    ws.set_svn_enabled(false).unwrap();
    wait_until(|| SERVER_CANCELLED.load(SeqCst).then_some(()));
    disabled(&mut ws);
    ws.set_svn_enabled(true).unwrap();
    assert_eq!(ws.svn_changes_page(0, 1), SvnChangesPage::Closed);
    assert!(!store.load().unwrap().vcs.git);
}

#[test]
fn svn_api_dispatches_wire_commands_and_queries() {
    use quickthorn_api::{Command, Query, QueryResult};
    use serde_json::json;

    fn scan(root: &Path, _: &AtomicBool) -> io::Result<Status> {
        Ok(Status {
            working_copy_root: root.into(),
            repository_url: "file:///fixture".into(),
            revision_range: 1..=1,
            changes: vec![change(root, FILE)],
            partial: false,
        })
    }

    let (dir, mut ws) = fixture();
    attach_settings(&mut ws, dir.path());
    ws.svn_changes = SvnChanges::new(
        discover,
        scan,
        |_, _| Err(Error::MissingExecutable),
        || true,
    );
    let registry = crate::build_registry().unwrap();
    let keymap = crate::keymap::default_keymap().unwrap();
    let command = |ws: &mut Workspace, cmd: Command, wire| {
        assert_eq!(serde_json::to_value(&cmd).unwrap(), wire);
        let cmd = serde_json::from_value(wire).unwrap();
        crate::dispatch::handle_command(ws, &registry, cmd)
    };
    let query = |ws: &mut Workspace, query: Query, wire| {
        assert_eq!(serde_json::to_value(&query).unwrap(), wire);
        let query = serde_json::from_value(wire).unwrap();
        let result = crate::dispatch::handle_query(Some(ws), &registry, &keymap, query).unwrap();
        serde_json::from_value::<QueryResult>(serde_json::to_value(result).unwrap()).unwrap()
    };
    let page = |ws: &mut Workspace| match query(
        ws,
        Query::SvnChanges {
            offset: 0,
            limit: 1,
        },
        json!({"SvnChanges": {"offset": 0, "limit": 1}}),
    ) {
        QueryResult::SvnChanges(page) => page,
        other => panic!("missing SVN page: {other:?}"),
    };

    assert!(matches!(page(&mut ws), SvnChangesPage::Disabled));
    command(
        &mut ws,
        Command::SetSvnEnabled { enabled: true },
        json!({"SetSvnEnabled": {"enabled": true}}),
    )
    .unwrap();
    assert!(matches!(
        query(&mut ws, Query::SvnSettings, json!("SvnSettings")),
        QueryResult::SvnSettings {
            installed: true,
            enabled: true
        }
    ));
    command(
        &mut ws,
        Command::OpenSvnChanges {
            pane: PaneSide::Left,
        },
        json!({"OpenSvnChanges": {"pane": "left"}}),
    )
    .unwrap();
    let generation = wait_until(|| match page(&mut ws) {
        SvnChangesPage::Ready {
            generation, rows, ..
        } => {
            assert_eq!(Path::new(&rows[0].path), Path::new(FILE));
            Some(generation)
        }
        _ => None,
    });

    command(&mut ws, Command::CheckSvnServer, json!("CheckSvnServer")).unwrap();
    wait_until(|| {
        matches!(
            page(&mut ws),
            SvnChangesPage::Ready {
                server_check: SvnServerCheckState::MissingExecutable(_),
                ..
            }
        )
        .then_some(())
    });
    command(
        &mut ws,
        Command::JumpSvnChange {
            generation,
            index: 0,
        },
        json!({"JumpSvnChange": {"generation": generation, "index": 0}}),
    )
    .unwrap();
    assert_eq!(
        ws.column(PaneSide::Left).active().file().unwrap().path(),
        &path("/external")
    );
    command(
        &mut ws,
        Command::RefreshSvnChanges,
        json!("RefreshSvnChanges"),
    )
    .unwrap();
    wait_until(|| {
        matches!(
        page(&mut ws),
        SvnChangesPage::Ready { generation: current, refreshing: false, server_check: SvnServerCheckState::NotRun, .. } if current != generation
    ).then_some(())
    });
}
