use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{FileColor, FileColorSlot};
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use ratatui::Terminal;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::Arc;

#[test]
fn file_color_named_fallback_and_precedence_reach_rendered_cells() {
    let mut row = Row {
        name: "link.zip".into(),
        size: 0,
        is_dir: false,
        is_symlink: true,
        is_hidden: false,
        mtime: None,
        selected: false,
        pending_cut: true,
        dir_size_computed: false,
        dir_size_pending: false,
        is_parent: false,
        match_line: None,
        match_column: None,
        entry_token: None,
        file_color: Some(FileColor {
            slot: FileColorSlot::Teal,
            rule_id: "archives".into(),
        }),
        content_identity: None,
        entry_kind: None,
    };
    for (choice, truecolor, monochrome) in [
        (ThemeChoice::Light, false, false),
        (ThemeChoice::System, true, false),
        (ThemeChoice::NightQuickthorn, true, true),
        (ThemeChoice::NightQuickthorn, true, false),
    ] {
        let theme = TuiTheme::from_capabilities(choice, truecolor, monochrome);
        let plain_name = if monochrome {
            theme.symlink.fg.unwrap()
        } else if choice == ThemeChoice::NightQuickthorn {
            let color = theme.file_color(FileColorSlot::Teal).unwrap();
            assert!(matches!(color, Color::Rgb(..)));
            color
        } else {
            Color::Cyan
        };
        for (selected, dim_ignored, expected) in [
            (false, false, plain_name),
            (false, true, theme.muted.fg.unwrap()),
            (true, true, theme.selection.fg.unwrap()),
            (false, false, plain_name),
        ] {
            row.selected = selected;
            let line = format_row_with_details(
                &row,
                RowDetails {
                    marker: Some(quickthorn_api::GitMarker::Ignored),
                    dim_ignored,
                    ..RowDetails::default()
                },
                true,
                true,
                &theme,
                &Columns::for_usage(100, false),
            );
            let mut terminal = Terminal::new(TestBackend::new(100, 1)).unwrap();
            terminal
                .draw(|frame| {
                    frame.render_widget(Paragraph::new(line).style(theme.primary), frame.area());
                })
                .unwrap();
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer[(0, 0)].fg, theme.active_border.fg.unwrap());
            assert_eq!(buffer[(2, 0)].fg, theme.warning.fg.unwrap());
            let name = &buffer[(5, 0)];
            assert_eq!(name.symbol(), "l");
            assert_eq!(name.fg, expected);
            let extension = buffer
                .content()
                .iter()
                .rfind(|cell| cell.symbol() == "z")
                .unwrap();
            assert_eq!(
                extension.fg,
                if monochrome && !selected {
                    theme.muted.fg.unwrap()
                } else {
                    expected
                }
            );
            if expected == plain_name && !monochrome {
                assert_ne!(buffer[(3, 0)].fg, expected, "link marker");
            }
            if !truecolor || choice == ThemeChoice::System {
                for cell in buffer.content() {
                    assert!(!matches!(cell.fg, Color::Rgb(..)));
                    assert!(!matches!(cell.bg, Color::Rgb(..)));
                }
            }
        }
    }
}

struct SteppedWallClock(AtomicI64);

impl quickthorn_core::WallClock for SteppedWallClock {
    fn now_unix_seconds(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}

struct RecoverableRemote {
    files: quickthorn_testkit::FakeVfs,
    mtime: i64,
    lost: AtomicBool,
    recovery_reads: AtomicU32,
}

impl quickthorn_vfs::VfsProvider for RecoverableRemote {
    fn kind(&self) -> quickthorn_vfs::ProviderKind {
        quickthorn_vfs::ProviderKind::Sftp
    }

    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.files.capabilities()
    }

    fn metadata(
        &self,
        path: &quickthorn_vfs::VPath,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.files.metadata(path)
    }

    fn list(
        &self,
        path: &quickthorn_vfs::VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        let mtime = self.mtime;
        Ok(quickthorn_vfs::ListingStream::from_iter(
            self.files.list(path, opts)?.map(move |entry| {
                let mut entry = entry?;
                entry.metadata.mtime = Some(mtime);
                Ok(entry)
            }),
        ))
    }

    fn mkdir(&self, path: &quickthorn_vfs::VPath) -> quickthorn_vfs::Result<()> {
        self.files.mkdir(path)
    }

    fn lost_provider_signal(&self, _: &quickthorn_vfs::VPath) -> bool {
        self.recovery_reads.fetch_add(1, Ordering::Relaxed);
        self.lost.load(Ordering::Relaxed)
    }
}

#[test]
fn file_color_remote_rechecks_age_without_using_windows_to_poll_recovery() {
    let root = tempfile::tempdir().unwrap();
    let mtime = 1_800_000_000;
    let rule = r#"version = 1
[[rule]]
id = "recent"
name = "Recent"
color = "teal"
newer_than = "1h"
"#;
    let rules = root.path().join("file-colors.toml");
    std::fs::write(&rules, rule).unwrap();
    let clock = Arc::new(SteppedWallClock(AtomicI64::new(mtime)));
    let remote = Arc::new(RecoverableRemote {
        files: quickthorn_testkit::FakeVfsBuilder::new()
            .file("/recent.zip", 3)
            .build(),
        mtime,
        lost: AtomicBool::new(false),
        recovery_reads: AtomicU32::new(0),
    });
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_file_color_store(quickthorn_core::file_colors::FileColorStore::at(&rules));
        ws.set_find_time(clock.clone(), Arc::new(quickthorn_core::OsLocalZone));
        let location = quickthorn_core::Location::sftp("fixture", "fixture.invalid", 22, "/");
        let path = quickthorn_vfs::VPath::from_os_path(&location.root).unwrap();
        ws.register_remote(location, remote.clone()).unwrap();
        ws.navigate_route(
            PaneSide::Right,
            quickthorn_api::PaneRoute::File {
                path: quickthorn_api::VPathRepr::from(path.display()),
                remote: Some(quickthorn_api::RemoteRouteIdentity::Sftp {
                    host: "fixture.invalid".into(),
                    port: 22,
                    username: "fixture".into(),
                    root: "/".into(),
                    relative_path: String::new(),
                }),
            },
        )
        .unwrap();
    });
    let mut terminal = Terminal::new(TestBackend::new(120, 26)).unwrap();
    let settle_by = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let settled = app.shell.with_workspace(|ws, reg, km| {
            [PaneSide::Left, PaneSide::Right].into_iter().all(|side| {
                let tab = ws.column(side).active().id();
                let window = handle_query(Some(ws), reg, km, Query::ListWindow { tab, offset: 0, len: 1 }).unwrap();
                matches!(window, QueryResult::Window(window) if window.enumeration_phase == EnumerationPhase::Complete)
            })
        });
        if settled {
            break;
        }
        assert!(
            std::time::Instant::now() < settle_by,
            "remote listing did not settle"
        );
        std::thread::yield_now();
    }
    app.render_live_at(&mut terminal, mtime).unwrap();
    app.render_live_at(&mut terminal, mtime).unwrap();

    app.reset_query_counts();
    let checks = remote.recovery_reads.load(Ordering::Relaxed);
    app.render_live_at(&mut terminal, mtime + 1).unwrap();
    assert_eq!(app.query_counts().list_window, 0, "idle remote draw");
    assert_eq!(remote.recovery_reads.load(Ordering::Relaxed) - checks, 1);

    let deadline = app
        .right_scroll
        .cached
        .borrow()
        .as_ref()
        .unwrap()
        .window
        .file_colors_recheck_at
        .unwrap();
    clock.0.store(deadline, Ordering::Relaxed);
    app.render_live_at(&mut terminal, deadline).unwrap();
    assert_eq!(app.query_counts().list_window, 1, "remote colour deadline");
    let cached = app.right_scroll.cached.borrow();
    let window = &cached.as_ref().unwrap().window;
    assert!(window.file_colors_recheck_at.is_none());
    assert!(window.rows.iter().all(|row| row.file_color.is_none()));
    drop(cached);

    app.reset_query_counts();
    let checks = remote.recovery_reads.load(Ordering::Relaxed);
    remote.lost.store(true, Ordering::Relaxed);
    app.render_live_at(&mut terminal, deadline + 1).unwrap();
    assert_eq!(remote.recovery_reads.load(Ordering::Relaxed) - checks, 1);
    assert_eq!(
        app.query_counts().list_window,
        0,
        "recovery without colour polling"
    );
    let snapshot = app.workspace_snapshot().unwrap();
    let tab = find_tab(&snapshot.right.tabs, snapshot.right.active_tab).unwrap();
    assert!(matches!(
        tab.route,
        quickthorn_api::PaneRoute::Unavailable {
            cause: quickthorn_api::UnavailableCause::UnreachableHost,
            ..
        }
    ));
}

#[test]
fn file_color_rechecks_each_visible_window_once_when_its_deadline_arrives() {
    let root = tempfile::tempdir().unwrap();
    let store = tempfile::tempdir().unwrap();
    let entry = root.path().join("recent.zip");
    std::fs::write(&entry, b"").unwrap();
    let mtime = std::fs::metadata(entry)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let rules = store.path().join("file-colors.toml");
    std::fs::write(
        &rules,
        r#"version = 1
[[rule]]
id = "recent"
name = "Recent"
color = "teal"
newer_than = "1h"
"#,
    )
    .unwrap();
    let clock = Arc::new(SteppedWallClock(AtomicI64::new(mtime)));
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_file_color_store(quickthorn_core::file_colors::FileColorStore::at(&rules));
        ws.set_find_time(clock.clone(), Arc::new(quickthorn_core::OsLocalZone));
    });
    let mut terminal = Terminal::new(TestBackend::new(120, 26)).unwrap();
    let settle_by = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        app.render_live_at(&mut terminal, mtime).unwrap();
        if app.left_scroll.cached.borrow().is_some() && app.right_scroll.cached.borrow().is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < settle_by,
            "listing fixture did not settle"
        );
        std::thread::yield_now();
    }
    let check_window = |scroll: &PaneScroll, colored: bool| {
        let cached = scroll.cached.borrow();
        let window = &cached.as_ref().unwrap().window;
        let row = window
            .rows
            .iter()
            .find(|row| row.name == "recent.zip")
            .unwrap();
        assert_eq!(row.file_color.is_some(), colored);
        window.file_colors_recheck_at
    };
    let deadline = check_window(&app.left_scroll, true).unwrap();
    assert_eq!(check_window(&app.right_scroll, true), Some(deadline));

    app.reset_query_counts();
    app.render_live_at(&mut terminal, deadline - 1).unwrap();
    assert_eq!(app.query_counts().list_window, 0);

    app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert_eq!(app.mode(), &UiMode::CommandDock);
    app.render_live_at(&mut terminal, deadline - 1).unwrap();
    app.reset_query_counts();
    app.render_live_at(&mut terminal, deadline - 1).unwrap();
    assert_eq!(app.query_counts().list_window, 0, "idle command dock draw");

    clock.0.store(deadline, Ordering::Relaxed);
    app.render_live_at(&mut terminal, deadline).unwrap();
    assert_eq!(app.query_counts().list_window, 2);
    assert_eq!(check_window(&app.left_scroll, false), None);
    assert_eq!(check_window(&app.right_scroll, false), None);
    app.render_live_at(&mut terminal, deadline + 60).unwrap();
    assert_eq!(app.query_counts().list_window, 2);

    app.handle_events([ApiEvent::FileColorsChanged {
        revision: "changed".into(),
    }]);
    app.render_live_at(&mut terminal, deadline + 60).unwrap();
    assert_eq!(app.query_counts().list_window, 4);
}

#[test]
fn file_color_hidden_tab_rescan_leaves_visible_windows_cached() {
    let root = tempfile::tempdir().unwrap();
    let remote = Arc::new(RecoverableRemote {
        files: quickthorn_testkit::FakeVfsBuilder::new()
            .file("/entry", 1)
            .build(),
        mtime: 1_800_000_000,
        lost: AtomicBool::new(false),
        recovery_reads: AtomicU32::new(0),
    });
    let mut app = crate::test_support::open_isolated_app(root.path());
    let (hidden, mut new_folder) = app.shell.with_workspace_mut(|ws, _| {
        let location = quickthorn_core::Location::sftp("fixture", "fixture.invalid", 22, "/");
        let path = quickthorn_vfs::VPath::from_os_path(&location.root).unwrap();
        ws.register_remote(location, remote.clone()).unwrap();

        let side = PaneSide::Left;
        let visible = ws.column(side).active_index();
        ws.new_tab(side).unwrap();
        ws.navigate(side, path.clone()).unwrap();
        let hidden = ws.column(side).active().id();
        ws.set_active_tab(side, visible).unwrap();
        (hidden, path)
    });
    let mut terminal = Terminal::new(TestBackend::new(120, 26)).unwrap();
    let settle_by = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        app.render_live_at(&mut terminal, remote.mtime).unwrap();
        let hidden_settled = app.shell.with_workspace(|ws, _, _| {
            ws.find_tab(hidden)
                .unwrap()
                .file()
                .unwrap()
                .session()
                .enumeration_phase()
                == quickthorn_core::EnumerationPhase::Complete
        });
        if hidden_settled
            && app.left_scroll.cached.borrow().is_some()
            && app.right_scroll.cached.borrow().is_some()
        {
            break;
        }
        assert!(std::time::Instant::now() < settle_by, "tabs did not settle");
        std::thread::yield_now();
    }

    new_folder.push(quickthorn_vfs::VfsName::from("created"));
    let (fault, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::List);
    remote.files.schedule(fault);
    let engine = app
        .shell
        .with_workspace(|ws, _, _| ws.engine().unwrap().clone());
    let job = engine
        .submit(quickthorn_ops::JobSpec::new(
            quickthorn_ops::JobRequest::Mkdir { path: new_folder },
            quickthorn_ops::ConflictPolicy::Fail,
        ))
        .unwrap();
    assert_eq!(engine.wait(job), Some(quickthorn_ops::JobState::Completed));
    let rescan_pending = app.shell.with_workspace_mut(|ws, _| {
        ws.reconcile_completed_operations();
        ws.has_pending_rescans()
    });
    let held = gate.wait_until_entered(std::time::Duration::from_secs(5));
    app.reset_query_counts();
    let draw = app.render_live_at(&mut terminal, remote.mtime + 1);
    let still_held = gate.waiting() == 1;
    gate.release();
    assert!(
        rescan_pending && held && still_held,
        "hidden rescan was not held during the draw"
    );
    draw.unwrap();
    assert_eq!(
        app.query_counts().list_window,
        0,
        "idle draw during a hidden tab rescan"
    );
}
