//! F9/4.1: real terminal shell answers must correspond to saved files and cache.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_api::{Command, FavoritesImportState, Query, QueryResult};
use serde_json::json;
use std::{
    fs,
    time::{Duration, Instant},
};

#[test]
fn favorites_interchange_terminal_shell_publishes_apply_export_and_undo() {
    let root = tempfile::tempdir().unwrap();
    let app = crate::test_support::open_isolated_app(root.path());
    let state = &app.shell;
    let source = root.path().join("source.ini");
    fs::write(
        &source,
        format!(
            "[DirMenu]\nmenu1=Terminal import\ncmd1=cd {}\n",
            root.path().display()
        ),
    )
    .unwrap();
    let execute = |id: &str, args| {
        state.dispatch_command(Command::Execute {
            id: id.into(),
            args,
            binding_chord: None,
        })
    };
    let Some(QueryResult::FavoritesImportStarted(started)) = execute(
        "hotlist.import.preview",
        json!({"source":"total_commander","path":source}),
    )
    .unwrap() else {
        panic!("preview identity")
    };
    assert_eq!(started.state, FavoritesImportState::Pending);
    let deadline = Instant::now() + Duration::from_secs(15);
    let window = loop {
        let QueryResult::FavoritesImportPreview(window) = state
            .with_workspace(|ws, reg, km| {
                quickthorn_core::handle_query(
                    Some(ws),
                    reg,
                    km,
                    Query::FavoritesImportPreview {
                        preview: started.preview.clone(),
                        offset: 0,
                        len: 50,
                        status: None,
                    },
                )
            })
            .unwrap()
        else {
            panic!("preview")
        };
        if window.state != FavoritesImportState::Pending {
            break window;
        }
        assert!(Instant::now() < deadline, "worker watchdog");
        std::thread::yield_now();
    };
    assert_eq!(window.state, FavoritesImportState::Ready);
    let Some(QueryResult::FavoritesImportApplied(applied)) = execute(
        "hotlist.import.apply",
        json!({"preview":started.preview,"expected_revision":window.store_revision}),
    )
    .unwrap() else {
        panic!("applied")
    };
    let QueryResult::Hotlist(live) = state
        .with_workspace(|ws, reg, km| {
            quickthorn_core::handle_query(Some(ws), reg, km, Query::hotlist())
        })
        .unwrap()
    else {
        panic!("live collection")
    };
    assert_eq!(live.entries.len(), 1);
    assert_eq!(live.entries[0].name, "Terminal import");
    assert_eq!(applied.favorite_ids, vec![live.entries[0].id.clone()]);
    let store = state.with_workspace(|ws, _, _| ws.hotlist_store().unwrap().clone());
    assert_eq!(store.load().unwrap().entries()[0].id, live.entries[0].id);
    let destination = root.path().join("portable.toml");
    let Some(QueryResult::FavoritesExported(exported)) = execute(
        "hotlist.export",
        json!({"format":"quickthorn","path":destination}),
    )
    .unwrap() else {
        panic!("exported")
    };
    assert_eq!(exported.written, live.entries.len() as u64);
    assert!(fs::read_to_string(destination)
        .unwrap()
        .contains("Terminal import"));
    execute("hotlist.undo",json!({"expected_revision":applied.revision,"mutation":{"kind":"undo","token":applied.undo_token.unwrap()}})).unwrap();
    assert!(store.load().unwrap().entries().is_empty());
}

fn render(app: &mut super::App) -> String {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 35)).unwrap();
    let frame = terminal.draw(|frame| app.draw(frame)).unwrap();
    let mut screen = String::new();
    for y in 0..frame.buffer.area.height {
        for x in 0..frame.buffer.area.width {
            screen.push_str(frame.buffer[(x, y)].symbol());
        }
        screen.push('\n');
    }
    screen
}

#[test]
fn favorites_interchange_5_4_help_points_to_cli_and_explains_refresh_platforms_and_undo() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let root = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.open_help().unwrap();
    app.help.as_mut().unwrap().focus("hotlist.manage_open", 30);
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let screen = render(&mut app);
    for text in [
        "quickthorn-cli hotlist import --from tc wincmd.ini --dry-run",
        "--store",
        "QUICKTHORN_HOTLIST_FILE",
        "Ctrl+R",
        "Explorer Quick Access requires Windows",
        "Finder sidebar import is unsupported",
        "One-shot CLI imports have no cross-process Undo",
        "same workspace session",
    ] {
        assert!(screen.contains(text), "missing {text:?}:\n{screen}");
    }
}

#[test]
fn favorites_interchange_5_4_open_manager_refreshes_an_external_import_without_restarting() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use quickthorn_api::{FavoriteRecord, FavoritesImportApplyArgs, FavoritesImportPreviewArgs};
    use quickthorn_core::{FavoriteStore, Workspace};
    use quickthorn_vfs::{MountTable, ProviderKind, VPath};
    use std::sync::Arc;

    let root = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app(root.path());
    let store = app
        .shell
        .with_workspace(|ws, _, _| ws.hotlist_store().unwrap().clone());
    let baseline = FavoriteRecord::folder(
        "",
        "Baseline",
        quickthorn_core::favorite_local_target(&VPath::from_os_path(root.path()).unwrap()),
    );
    app.execute_command("hotlist.add", json!({ "record": baseline }))
        .unwrap();
    let before = store.load().unwrap();
    app.open_favorites_manager().unwrap();
    let baseline_screen = render(&mut app);
    assert!(baseline_screen.contains("Baseline"), "{baseline_screen}");
    assert!(!baseline_screen.contains("Imported folder"));
    let revision = app.manager.as_ref().unwrap().revision().to_string();

    // A separate workspace uses the production preview/apply path against the
    // already-open TUI's store. No CLI binary or nested Cargo is needed here.
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(
            quickthorn_testkit::FakeVfs::builder()
                .build()
                .with_kind(ProviderKind::Local),
        ),
    );
    let mut writer = Workspace::new(mounts, VPath::root(), VPath::root()).unwrap();
    writer
        .attach_hotlist_store(FavoriteStore::at(store.path()))
        .unwrap();
    let source = root.path().join("portable.toml");
    let path = root.path().to_str().unwrap().replace('\\', "/");
    fs::write(
        &source,
        format!(
            r#"format = "quickthorn-favorites"
version = 1
[[group]]
name = "Declared first"
[[group]]
name = "Used first"
[[favorite]]
label = "Imported folder"
group = "Used first"
alias = "imported"
quick_key = 3
[favorite.target]
kind = "local"
path = "{path}/folder"
[[favorite]]
label = "Imported pair"
group = "Declared first"
kind = "pair"
[favorite.left]
kind = "local"
path = "{path}/left"
[favorite.right]
kind = "local"
path = "{path}/right"
[[favorite]]
label = "Imported dynamic"
group = "Declared first"
[favorite.target]
kind = "template"
template = "{{home}}/imports/{{yyyy}}"
"#
        ),
    )
    .unwrap();
    let started = writer
        .begin_favorites_import_preview(FavoritesImportPreviewArgs {
            source: quickthorn_api::FavoritesImportSource::Quickthorn,
            path: Some(source.to_str().unwrap().into()),
            options: Default::default(),
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let preview = loop {
        let window = writer
            .favorites_import_preview_window(&started.preview, 0, None, None)
            .unwrap();
        if window.state != FavoritesImportState::Pending {
            break window;
        }
        assert!(Instant::now() < deadline, "external preview watchdog");
        std::thread::yield_now();
    };
    assert_eq!(
        preview.state,
        FavoritesImportState::Ready,
        "{:?}",
        preview.error
    );
    let write = writer
        .prepare_favorites_import_apply(&FavoritesImportApplyArgs {
            preview: started.preview,
            expected_revision: preview.store_revision.unwrap(),
            select: None,
            select_all: false,
            exclude: Vec::new(),
        })
        .unwrap();
    let applied = writer
        .finish_favorites_import_apply(write.perform())
        .unwrap();
    let saved = store.load().unwrap();
    assert_eq!(
        saved.entries().len(),
        before.entries().len() + applied.favorite_ids.len()
    );
    assert_eq!(
        saved
            .groups()
            .iter()
            .map(|g| g.name.as_str())
            .collect::<Vec<_>>(),
        ["Declared first", "Used first"]
    );
    assert!(
        !render(&mut app).contains("Imported folder"),
        "manager is still its original observation"
    );
    assert_eq!(app.manager.as_ref().unwrap().revision(), revision);

    app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    assert_eq!(app.manager.as_ref().unwrap().revision(), applied.revision);
    let screen = render(&mut app);
    for text in [
        "Baseline",
        "Imported folder",
        "Imported pair",
        "Imported dynamic",
    ] {
        assert!(
            screen.contains(text),
            "external import must reach the live manager: {screen}"
        );
    }
    assert_eq!(
        app.manager.as_ref().unwrap().selected_record(),
        Some(before.entries()[0].clone())
    );
    for record in saved.entries().iter().skip(before.entries().len()) {
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(
            app.manager.as_ref().unwrap().selected_record(),
            Some(record.clone())
        );
    }
    for group in saved.groups() {
        assert_eq!(
            app.manager.as_ref().unwrap().group_id_named(&group.name),
            Some(group.id.clone())
        );
    }
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    app.open_favorites_picker().unwrap();
    let screen = render(&mut app);
    for text in [
        "Imported folder",
        "Imported pair",
        "Imported dynamic",
        "Declared first",
        "Used first",
    ] {
        assert!(
            screen.contains(text),
            "picker must read the refreshed import: {screen}"
        );
    }
    assert!(screen.find("Declared first").unwrap() < screen.find("Used first").unwrap());
}
