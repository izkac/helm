use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::path::Path;
use std::str::FromStr;

fn key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    app.handle_key(KeyEvent::new(code, modifiers));
}
fn settle_folder_open(app: &mut App) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while app.folder_open.is_some() {
        app.handle_events([]);
        assert!(
            std::time::Instant::now() < deadline,
            "folder open did not settle"
        );
        std::thread::yield_now();
    }
}
fn text(app: &mut App, value: &str) {
    for c in value.chars() {
        key(app, KeyCode::Char(c), KeyModifiers::NONE);
    }
}
fn screen(app: &mut App, width: u16, height: u16) -> String {
    let mut term =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    let frame = term.draw(|f| app.draw(f)).unwrap();
    frame
        .buffer
        .content
        .chunks(width as usize)
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}
fn record(path: &Path) -> quickthorn_api::FavoriteRecord {
    let mut row = quickthorn_api::FavoriteRecord::folder(
        "proj",
        "Project fixture",
        quickthorn_core::favorite_local_target(
            &quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(path).unwrap()).unwrap(),
        ),
    );
    row.alias = Some("proj".into());
    row
}
fn fixture() -> (
    crate::test_support::IsolatedApp,
    tempfile::TempDir,
    quickthorn_core::FavoriteStore,
) {
    let tmp = tempfile::tempdir().unwrap();
    for p in [
        "source",
        "project",
        "project/src",
        "changed",
        "source/@types",
    ] {
        std::fs::create_dir_all(tmp.path().join(p)).unwrap();
    }
    std::fs::write(tmp.path().join("source/chosen"), b"alias picker bytes").unwrap();
    std::fs::write(tmp.path().join("project/src/exact-src"), b"src").unwrap();
    let app = crate::test_support::open_isolated_app(&tmp.path().join("source"));
    let store = quickthorn_core::FavoriteStore::at(tmp.path().join("favorites.toml"));
    store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Add {
                record: record(&tmp.path().join("project")),
            },
        )
        .unwrap();
    app.shell.with_workspace_mut(|ws, _| {
        while !ws
            .column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
        ws.attach_hotlist_store(store.clone()).unwrap();
        ws.select_by_pattern("chosen").unwrap();
    });
    (app, tmp, store)
}
fn open(app: &mut App, value: &str) {
    app.handle_chord(Chord::from_str("Ctrl+D").unwrap());
    text(app, value);
}
fn root(app: &App, pane: PaneSide) -> String {
    app.shell.with_workspace(|ws, _, _| {
        ws.column(pane)
            .active()
            .file()
            .unwrap()
            .session()
            .path()
            .to_string()
    })
}

#[test]
fn alias_tui_picker_previews_completes_errors_and_opens_exact_child() {
    let (mut app, tmp, _) = fixture();
    open(&mut app, "@pr");
    for width in [80, 120] {
        let s = screen(&mut app, width, 32);
        assert!(s.contains("@proj/"), "{s}");
        assert!(s.contains("./@pr"), "{s}");
    }
    key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(app.favorites.as_ref().unwrap().search_args().text, "@proj/");
    text(&mut app, "src");
    let s = screen(&mut app, 120, 32);
    assert!(s.contains("Open path"), "{s}");
    assert!(s.contains("Project fixture"), "{s}");
    let expected = app
        .favorites
        .as_ref()
        .unwrap()
        .displayed_alias()
        .unwrap()
        .display
        .clone();
    for (width, height) in [(80, 12), (120, 12), (48, 18)] {
        let mut collected = String::new();
        for _ in 0..12 {
            collected.push_str(&screen(&mut app, width, height));
            key(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
        }
        let compact = collected
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>();
        assert!(compact.contains("Openpath"), "{collected}");
        // Full details either fit or remain reachable through the shared pager.
        for part in expected.split('/') {
            if !part.is_empty() {
                assert!(compact.contains(part), "missing {part}: {collected}");
            }
        }
    }
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    settle_folder_open(&mut app);
    assert!(app.favorites.is_none(), "{:?}", app.last_error);
    for _ in quickthorn_testkit::tries() {
        if screen(&mut app, 120, 32).contains("exact-src") {
            break;
        }
        std::thread::yield_now();
    }
    assert!(screen(&mut app, 120, 32).contains("exact-src"));
    assert!(tmp.path().join("project/src/exact-src").is_file());
}

#[test]
fn alias_tui_all_modes_and_stale_require_deliberate_second_action() {
    for modifiers in [
        KeyModifiers::NONE,
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    ] {
        let (mut app, tmp, _) = fixture();
        open(&mut app, "@proj/src");
        let before = root(&app, PaneSide::Left);
        key(&mut app, KeyCode::Enter, modifiers);
        settle_folder_open(&mut app);
        let pane = if modifiers.contains(KeyModifiers::ALT) {
            PaneSide::Right
        } else {
            PaneSide::Left
        };
        assert!(
            root(&app, pane).ends_with("/project/src"),
            "{modifiers:?}: {:?}",
            app.last_error
        );
        if pane == PaneSide::Right {
            assert_eq!(root(&app, PaneSide::Left), before);
        }
        app.shell.with_workspace(|ws, _, _| {
            assert_eq!(
                ws.column(pane).tabs().len(),
                if modifiers.contains(KeyModifiers::CONTROL) {
                    2
                } else {
                    1
                }
            )
        });
        drop(tmp);
    }
    let (mut app, tmp, store) = fixture();
    open(&mut app, "@proj");
    let before = root(&app, PaneSide::Left);
    store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Edit {
                record: record(&tmp.path().join("changed")),
            },
        )
        .unwrap();
    app.shell
        .with_workspace_mut(|ws, _| ws.attach_hotlist_store(store).unwrap());
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(root(&app, PaneSide::Left), before);
    let s = screen(&mut app, 120, 32);
    assert!(s.contains("changed"), "{s}");
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    settle_folder_open(&mut app);
    assert!(
        root(&app, PaneSide::Left).ends_with("/changed"),
        "root={} picker={:?} err={:?}",
        root(&app, PaneSide::Left),
        app.favorites,
        app.last_error
    );
}

#[test]
fn alias_tui_picker_transfer_keeps_raw_identity_and_copies() {
    let (mut app, tmp, _) = fixture();
    open(&mut app, "@proj");
    key(&mut app, KeyCode::F(5), KeyModifiers::NONE);
    for _ in quickthorn_testkit::tries() {
        app.poll_transfer();
        if app.transfer_worker.is_none() {
            break;
        }
        std::thread::yield_now();
    }
    let s = screen(&mut app, 120, 32);
    assert!(s.contains("@proj"), "{s}");
    assert!(s.contains("Project fixture"), "{s}");
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    for _ in quickthorn_testkit::tries() {
        app.poll_transfer();
        if tmp.path().join("project/chosen").exists() {
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(
        std::fs::read(tmp.path().join("project/chosen")).unwrap(),
        b"alias picker bytes"
    );
}

#[test]
fn alias_tui_find_altgr_previews_and_starts_without_raw_persistence() {
    let (mut app, _tmp, _) = fixture();
    app.open_search_form().unwrap();
    app.mode = UiMode::Search;
    {
        let search = app.search.as_mut().unwrap();
        search.focus = SearchFocus::Root;
        search.drafts.root.clear();
    }
    key(
        &mut app,
        KeyCode::Char('@'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    );
    text(&mut app, "proj/src");
    assert_eq!(app.search.as_ref().unwrap().drafts.root, "@proj/src");
    let s = screen(&mut app, 120, 36);
    assert!(s.contains("Project fixture"), "{s}");
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        app.search.as_ref().unwrap().session.is_some(),
        "{:?}",
        app.last_error
    );
    app.shell.with_workspace(|ws, _, _| {
        assert!(
            !serde_json::to_string(&ws.find_session().unwrap().submitted())
                .unwrap()
                .contains("@proj")
        )
    });
}

#[test]
fn alias_tui_printable_text_beats_conflicting_bindings_and_release_is_ignored() {
    let (mut app, _tmp, _) = fixture();
    app.shell
        .dispatch_command(Command::RebindKey {
            args: None,
            chord: "Ctrl+Alt+@".into(),
            command: "panel.switch".into(),
        })
        .unwrap();
    open(&mut app, "");
    let pane = app.workspace_snapshot().unwrap().active_side;
    key(
        &mut app,
        KeyCode::Char('@'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    );
    assert_eq!(app.favorites.as_ref().unwrap().search_args().text, "@");
    assert_eq!(app.workspace_snapshot().unwrap().active_side, pane);
    app.handle_key(KeyEvent::new_with_kind(
        KeyCode::Char('x'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
        crossterm::event::KeyEventKind::Release,
    ));
    assert_eq!(app.favorites.as_ref().unwrap().search_args().text, "@");
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    app.open_search_form().unwrap();
    {
        let s = app.search.as_mut().unwrap();
        s.focus = SearchFocus::Root;
        s.drafts.root.clear();
    }
    key(
        &mut app,
        KeyCode::Char('c'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    );
    assert!(!app.should_quit);
    assert_eq!(app.search.as_ref().unwrap().drafts.root, "c");
}

#[test]
fn alias_tui_switch_uses_core_exact_tab_and_stale_current_observations() {
    let (mut app, tmp, store) = fixture();
    let observation = app.shell.with_workspace_mut(|ws, _| {
        ws.navigate(
            PaneSide::Right,
            quickthorn_vfs::VPath::from_os_path(
                &std::fs::canonicalize(tmp.path().join("project")).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        let tab = ws.column(PaneSide::Right).active();
        let observed = quickthorn_api::FolderExistingTab {
            pane: PaneSide::Right,
            tab: tab.id(),
            route_generation: tab.route_generation(),
        };
        ws.new_tab(PaneSide::Right).unwrap();
        observed
    });
    open(&mut app, "@proj");
    let activation = app
        .favorites
        .as_ref()
        .unwrap()
        .selected_activation(quickthorn_api::FolderOpenMode::SwitchTab)
        .unwrap();
    assert_eq!(activation.existing_tab, Some(observation.clone()));
    key(&mut app, KeyCode::Char('e'), KeyModifiers::CONTROL);
    app.shell.with_workspace(|ws, _, _| {
        assert_eq!(ws.column(PaneSide::Right).active().id(), observation.tab);
        assert_eq!(ws.column(PaneSide::Right).tabs().len(), 2);
    });
    open(&mut app, "@proj");
    store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Edit {
                record: record(&tmp.path().join("changed")),
            },
        )
        .unwrap();
    app.shell
        .with_workspace_mut(|ws, _| ws.attach_hotlist_store(store).unwrap());
    key(&mut app, KeyCode::Char('e'), KeyModifiers::CONTROL);
    assert!(app.favorites.is_some());
    assert!(app
        .favorites
        .as_ref()
        .unwrap()
        .selected_activation(quickthorn_api::FolderOpenMode::SwitchTab)
        .is_none());
    let before = app.workspace_snapshot().unwrap();
    key(&mut app, KeyCode::Char('e'), KeyModifiers::CONTROL);
    assert_eq!(app.workspace_snapshot().unwrap(), before);
}

#[test]
fn alias_tui_transfer_altgr_text_beats_workspace_binding() {
    let (mut app, _tmp, _) = fixture();
    app.shell
        .dispatch_command(Command::RebindKey {
            args: None,
            chord: "Ctrl+Alt+@".into(),
            command: "panel.switch".into(),
        })
        .unwrap();
    key(&mut app, KeyCode::F(5), KeyModifiers::NONE);
    key(&mut app, KeyCode::Char('u'), KeyModifiers::CONTROL);
    key(
        &mut app,
        KeyCode::Char('@'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    );
    text(&mut app, "proj");
    let s = screen(&mut app, 120, 36);
    assert!(s.contains("Destination: @proj"), "{s}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        app.poll_transfer();
        let s = screen(&mut app, 120, 36);
        if s.contains("Project fixture") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{s}");
        std::thread::yield_now();
    }
    app.shell
        .with_workspace(|ws, _, _| assert!(ws.engine().unwrap().jobs().is_empty()));
}

#[test]
fn alias_tui_find_stale_unknown_and_save_keep_prior_results() {
    let (mut app, tmp, store) = fixture();
    app.open_search_form().unwrap();
    text(&mut app, "chosen");
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    let prior = app.search.as_ref().unwrap().session.unwrap();
    {
        let s = app.search.as_mut().unwrap();
        s.focus = SearchFocus::Root;
        s.drafts.root = "@proj/src".into();
    }
    let _ = screen(&mut app, 120, 36);
    store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Edit {
                record: record(&tmp.path().join("changed")),
            },
        )
        .unwrap();
    app.shell
        .with_workspace_mut(|ws, _| ws.attach_hotlist_store(store).unwrap());
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.search.as_ref().unwrap().session, Some(prior));
    let s = screen(&mut app, 120, 36);
    assert!(s.contains("changed"), "{s}");
    {
        let s = app.search.as_mut().unwrap();
        s.drafts.root = "@unknown".into();
    }
    let _ = screen(&mut app, 120, 36);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.search.as_ref().unwrap().session, Some(prior));
    {
        let s = app.search.as_mut().unwrap();
        s.controls.page = FindPage::Saved;
        s.controls.saved_name = "raw-alias".into();
    }
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.search.as_ref().unwrap().controls.error.is_some());
    app.shell.with_workspace(|ws, reg, km| {
        let QueryResult::SavedSearches(saved) =
            handle_query(Some(ws), reg, km, Query::SavedSearches).unwrap()
        else {
            panic!()
        };
        assert!(!saved.iter().any(|s| s.name == "raw-alias"));
    });
}

#[cfg(target_os = "linux")]
fn native_name() -> std::ffi::OsString {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(b"native-\xff".to_vec())
}

#[test]
fn alias_tui_completion_reopen_uses_fresh_generation_and_children() {
    let (mut app, tmp, _) = fixture();
    open(&mut app, "@proj/s");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !screen(&mut app, 120, 32).contains("Complete:src") {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    std::fs::create_dir(tmp.path().join("project/fresh-child")).unwrap();
    open(&mut app, "@proj/");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let s = screen(&mut app, 120, 32);
        if s.contains("Complete:fresh-child") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{s}");
        std::thread::yield_now();
    }
}

// macOS refuses to create a name that is not UTF-8.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn alias_tui_ordinary_native_child_keeps_typed_selection_and_tab_identity() {
    let (mut app, tmp, _) = fixture();
    let native = tmp.path().join("project").join(native_name());
    std::fs::create_dir(&native).unwrap();
    std::fs::write(native.join("native-only"), b"exact native ordinary child").unwrap();
    let prefix = quickthorn_vfs::VPath::from_os_path(
        &std::fs::canonicalize(tmp.path().join("project")).unwrap(),
    )
    .unwrap();
    open(&mut app, &format!("{prefix}/native-"));
    key(&mut app, KeyCode::Char('i'), KeyModifiers::CONTROL);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !screen(&mut app, 120, 32).contains("Complete:native-") {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    let exact = quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(&native).unwrap()).unwrap(),
    );
    assert_eq!(
        app.favorites
            .as_ref()
            .unwrap()
            .selected_activation(quickthorn_api::FolderOpenMode::Current)
            .unwrap()
            .target,
        Some(exact.clone())
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 32)).unwrap();
    let frame = terminal.draw(|f| app.draw(f)).unwrap();
    let styles = frame
        .buffer
        .content
        .chunks(120)
        .map(|row| {
            (
                row.iter().map(|c| c.symbol()).collect::<String>(),
                row[0].modifier.contains(ratatui::style::Modifier::REVERSED),
            )
        })
        .collect::<Vec<_>>();
    key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(
        app.favorites
            .as_ref()
            .unwrap()
            .selected_activation(quickthorn_api::FolderOpenMode::Current)
            .unwrap()
            .target,
        Some(exact)
    );
    for (text, reversed) in styles {
        if text.starts_with("Open path") {
            assert!(!reversed);
        }
        if text.starts_with("Complete:") {
            assert!(reversed);
        }
    }
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !screen(&mut app, 120, 32).contains("native-only") {
        app.handle_events([]);
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
}
#[cfg(windows)]
fn native_name() -> std::ffi::OsString {
    use std::os::windows::ffi::OsStringExt;
    std::ffi::OsString::from_wide(&[110, 97, 116, 105, 118, 101, 45, 0xd800])
}

// macOS refuses to create a name that is not UTF-8.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn alias_tui_native_picker_stale_retry_keeps_exact_current_child() {
    for accept_tab in [false, true] {
        for switch in [false, true] {
            let (mut app, tmp, store) = fixture();
            let native_a = tmp.path().join("project").join(native_name());
            let native_b = tmp.path().join("changed").join(native_name());
            let decoy = tmp.path().join("changed/native-�");
            for (dir, marker) in [
                (&native_a, "native-a"),
                (&native_b, "native-b"),
                (&decoy, "unicode-decoy"),
            ] {
                std::fs::create_dir(dir).unwrap();
                std::fs::write(dir.join(marker), marker.as_bytes()).unwrap();
            }
            let path = |dir: &Path| {
                quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(dir).unwrap()).unwrap()
            };
            let observed = app.shell.with_workspace_mut(|ws, _| {
                let mut tabs = Vec::new();
                for dir in [&native_a, &native_b, &decoy] {
                    ws.navigate(PaneSide::Right, path(dir)).unwrap();
                    let tab = ws.column(PaneSide::Right).active();
                    tabs.push(quickthorn_api::FolderExistingTab {
                        pane: PaneSide::Right,
                        tab: tab.id(),
                        route_generation: tab.route_generation(),
                    });
                    ws.new_tab(PaneSide::Right).unwrap();
                }
                ws.navigate(PaneSide::Right, path(&tmp.path().join("source")))
                    .unwrap();
                tabs
            });
            // The snapshots below must not differ by a listing that finishes in between.
            while !app.shell.with_workspace(|ws, _, _| {
                ws.column(PaneSide::Right)
                    .tabs()
                    .iter()
                    .all(|tab| tab.file().unwrap().session().is_complete())
            }) {
                std::thread::yield_now();
            }
            open(&mut app, "@proj/native-");
            for _ in quickthorn_testkit::tries() {
                if screen(&mut app, 120, 32).contains("Complete:native-") {
                    break;
                }
                std::thread::yield_now();
            }
            assert!(screen(&mut app, 120, 32).contains("Complete:native-"));
            key(
                &mut app,
                if accept_tab {
                    KeyCode::Tab
                } else {
                    KeyCode::Down
                },
                KeyModifiers::NONE,
            );
            assert_eq!(
                app.favorites
                    .as_ref()
                    .unwrap()
                    .displayed_alias()
                    .unwrap()
                    .target,
                quickthorn_core::favorite_local_target(&path(&native_a))
            );
            let before = app.workspace_snapshot().unwrap();
            store
                .mutate(
                    None,
                    quickthorn_api::FavoriteMutation::Edit {
                        record: record(&tmp.path().join("changed")),
                    },
                )
                .unwrap();
            app.shell
                .with_workspace_mut(|ws, _| ws.attach_hotlist_store(store).unwrap());
            let (code, modifiers, mode) = if switch {
                (
                    KeyCode::Char('e'),
                    KeyModifiers::CONTROL,
                    quickthorn_api::FolderOpenMode::SwitchTab,
                )
            } else {
                (
                    KeyCode::Enter,
                    KeyModifiers::NONE,
                    quickthorn_api::FolderOpenMode::Current,
                )
            };
            key(&mut app, code, modifiers);
            assert_eq!(app.workspace_snapshot().unwrap(), before);
            app.poll_favorites_completion();
            let view = screen(&mut app, 120, 36);
            assert!(
                !view.contains("Complete:native-"),
                "the old child window must not republish after stale redisplay: {view}"
            );
            assert!(view.contains("changed"), "{view}");
            let expected_target = quickthorn_core::favorite_local_target(&path(&native_b));
            let retry = app
                .favorites
                .as_ref()
                .unwrap()
                .selected_activation(mode)
                .unwrap();
            assert_eq!(
                retry.target,
                Some(expected_target.clone()),
                "Tab={accept_tab}, Switch={switch}"
            );
            assert!(
                retry.path.is_none(),
                "native retry must not reparse display text"
            );
            assert_eq!(retry.alias.as_ref().unwrap().target, expected_target);
            if switch {
                assert_eq!(retry.existing_tab, Some(observed[1].clone()));
            }
            key(&mut app, code, modifiers);
            settle_folder_open(&mut app);
            assert!(app.favorites.is_none(), "{:?}", app.last_error);
            app.shell.with_workspace(|ws, _, _| {
                let pane = if switch {
                    PaneSide::Right
                } else {
                    PaneSide::Left
                };
                assert_eq!(
                    ws.column(pane).active().file().unwrap().path(),
                    &path(&native_b)
                );
                if switch {
                    assert_eq!(ws.column(pane).active().id(), observed[1].tab);
                }
            });
            for _ in quickthorn_testkit::tries() {
                if screen(&mut app, 120, 36).contains("native-b") {
                    break;
                }
                std::thread::yield_now();
            }
            let landed = screen(&mut app, 120, 36);
            assert!(landed.contains("native-b"), "{landed}");
            assert!(!landed.contains("unicode-decoy"), "{landed}");
            let after = app.workspace_snapshot().unwrap();
            if switch {
                assert_eq!(after.left, before.left);
                assert_eq!(after.active_side, observed[1].pane);
            } else {
                assert_eq!(after.right, before.right);
            }
            assert_eq!(after.left.tabs.len(), before.left.tabs.len());
            assert_eq!(after.right.tabs.len(), before.right.tabs.len());
            assert_eq!(
                std::fs::read(native_b.join("native-b")).unwrap(),
                b"native-b"
            );
            assert_eq!(
                std::fs::read(decoy.join("unicode-decoy")).unwrap(),
                b"unicode-decoy"
            );
        }
    }
}

// macOS refuses to create a name that is not UTF-8.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn alias_tui_native_child_tab_prefill_stale_confirmation_preserves_exact_target() {
    let (mut app, tmp, store) = fixture();
    let native_a = tmp.path().join("project").join(native_name());
    let native_b = tmp.path().join("changed").join(native_name());
    let decoy = tmp.path().join("changed/native-�");
    for dir in [&native_a, &native_b, &decoy] {
        std::fs::create_dir(dir).unwrap();
    }
    let observed = app.shell.with_workspace_mut(|ws, _| {
        let mut observations = Vec::new();
        for dir in [&native_a, &native_b, &decoy] {
            ws.navigate(
                PaneSide::Right,
                quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(dir).unwrap()).unwrap(),
            )
            .unwrap();
            let tab = ws.column(PaneSide::Right).active();
            observations.push(quickthorn_api::FolderExistingTab {
                pane: PaneSide::Right,
                tab: tab.id(),
                route_generation: tab.route_generation(),
            });
            ws.new_tab(PaneSide::Right).unwrap();
        }
        ws.navigate(
            PaneSide::Right,
            quickthorn_vfs::VPath::from_os_path(
                &std::fs::canonicalize(tmp.path().join("source")).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        observations
    });
    open(&mut app, "@proj/native-");
    for _ in quickthorn_testkit::tries() {
        if screen(&mut app, 120, 32).contains("Complete:native-") {
            break;
        }
        std::thread::yield_now();
    }
    assert!(screen(&mut app, 120, 32).contains("Complete:native-"));
    key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    let alias = app
        .favorites
        .as_ref()
        .unwrap()
        .displayed_alias()
        .unwrap()
        .clone();
    assert_eq!(
        alias.target,
        quickthorn_core::favorite_local_target(
            &quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(&native_a).unwrap())
                .unwrap()
        )
    );
    assert_eq!(alias.text, "@proj/native-�/");
    assert_eq!(alias.existing_tabs, vec![observed[0].clone()]);
    assert_eq!(
        app.favorites
            .as_ref()
            .unwrap()
            .selected_activation(quickthorn_api::FolderOpenMode::SwitchTab)
            .unwrap()
            .existing_tab,
        Some(observed[0].clone())
    );
    key(&mut app, KeyCode::F(5), KeyModifiers::NONE);
    for _ in quickthorn_testkit::tries() {
        app.poll_transfer();
        if app.transfer_worker.is_none() {
            break;
        }
        std::thread::yield_now();
    }
    let s = screen(&mut app, 120, 36);
    assert!(s.contains("@proj/native-�"), "{s}");
    store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Edit {
                record: record(&tmp.path().join("changed")),
            },
        )
        .unwrap();
    app.shell
        .with_workspace_mut(|ws, _| ws.attach_hotlist_store(store).unwrap());
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    for _ in quickthorn_testkit::tries() {
        app.poll_transfer();
        if app.transfer_worker.is_none() {
            break;
        }
        std::thread::yield_now();
    }
    assert!(!native_a.join("chosen").exists());
    assert!(!native_b.join("chosen").exists());
    let s = screen(&mut app, 120, 36);
    assert!(s.contains("changed"), "{s}");
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    for _ in quickthorn_testkit::tries() {
        app.poll_transfer();
        if native_b.join("chosen").exists() {
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(
        std::fs::read(native_b.join("chosen")).unwrap(),
        b"alias picker bytes"
    );
    assert!(!decoy.join("chosen").exists());
    assert!(!native_a.join("chosen").exists());
}

#[test]
fn alias_tui_find_multiple_root_completion_and_stale_index_keep_prior_session() {
    let (mut app, _tmp, _) = fixture();
    app.open_search_form().unwrap();
    {
        let s = app.search.as_mut().unwrap();
        s.drafts.name = "exact-src".into();
        s.controls.criteria.target = quickthorn_api::FindQueryTarget::Files;
        s.controls.page = FindPage::Advanced;
        s.controls.criteria.scope = quickthorn_api::FindScope::Custom;
        s.controls.criteria.roots.push(quickthorn_api::FindRoot {
            path: "@pr".into(),
            remote: None,
        });
        s.controls.field = s.controls.fields().len() - 1;
    }
    let _ = screen(&mut app, 120, 36);
    key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(
        app.search.as_ref().unwrap().controls.criteria.roots[1].path,
        "@proj/"
    );
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        app.search.as_ref().unwrap().session.is_some(),
        "{:?}",
        app.last_error
    );
    app.shell.with_workspace(|ws, _, _| {
        assert!(
            !serde_json::to_string(&ws.find_session().unwrap().submitted())
                .unwrap()
                .contains("@proj")
        )
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let view = app.query_find(0, 20).unwrap();
        if view.status.outcome != quickthorn_api::FindOutcome::Running {
            assert_eq!(
                view.page
                    .hits
                    .iter()
                    .map(|hit| hit.name.as_str())
                    .collect::<Vec<_>>(),
                vec!["exact-src"]
            );
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
}
