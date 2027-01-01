use super::App;
use crate::test_support::open_isolated_app_with_settings;
use crossterm::event::{KeyCode, KeyEvent};
use quickthorn_api::{
    ApiErrorKind, FindIndexFallbackReason, FindIndexMode, FindOutcome, ListingKind,
};
use quickthorn_platform::name_index::{
    translate, Availability, BackendId, Freshness, IndexProbe, NameMode, Omissions, RootCoverage,
};
use quickthorn_testkit::FakeNameIndex;
use ratatui::{backend::TestBackend, Terminal};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

fn screen(app: &mut App) -> String {
    screen_at_width(app, 150)
}

fn screen_at_width(app: &mut App, width: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, 30)).unwrap();
    app.render(&mut terminal).unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn press(app: &mut App, key: KeyCode) {
    app.handle_key(KeyEvent::from(key));
}

fn settled(app: &mut App) -> super::SearchView {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        app.handle_events(std::iter::empty());
        if let Ok(view) = app.query_find(0, 20) {
            if view.page.complete && view.status.outcome != FindOutcome::Running {
                app.reload_search_view();
                return view;
            }
        }
        assert!(Instant::now() < deadline, "Find did not settle");
        std::thread::yield_now();
    }
}

#[test]
fn find_index_tui_uses_setting_labels_source_and_repeats_submitted_search_as_folders() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_isolated_app_with_settings(dir.path(), "");
    // Use the same canonical spelling as the startup pane for the fake index.
    let logical = quickthorn_vfs::VPath::from_os_path(&dir.path().canonicalize().unwrap()).unwrap();
    let root = app
        .shell
        .with_workspace_mut(|ws, _| ws.vfs_provider().to_os_path(&logical))
        .unwrap();
    let indexed = root.join("report-indexed.txt");
    let omitted = root.join("report-omitted.txt");
    let stale = root.join("report-stale.txt");
    for path in [&indexed, &omitted] {
        std::fs::write(path, b"report").unwrap();
    }
    let backend = BackendId::Plocate;
    let hours = 30;
    let since = SystemTime::now() - Duration::from_secs(hours * 3600);
    let omission_text = ["Hidden files omitted", "System folders omitted"];
    let mut omissions = Omissions::default();
    for note in omission_text {
        omissions.push(note);
    }
    let query = translate(backend, "report", NameMode::Text)
        .unwrap()
        .remove(0);
    let fake = Arc::new(
        FakeNameIndex::new(IndexProbe {
            backend: Some(backend),
            version: None,
            availability: Availability::Available {
                freshness: Freshness::AsOf(since),
                omissions,
            },
        })
        .with_coverage(&root, RootCoverage::Covered)
        .with_candidates(&root, query, vec![indexed.clone(), stale]),
    );
    app.shell
        .with_workspace_mut(|ws, _| ws.set_name_index(fake.clone()));
    app.open_or_resume_search().unwrap();

    let form = screen(&mut app);
    assert!(
        form.contains("Search method: Index when possible"),
        "{form}"
    );
    assert!(form.contains("locate available"), "{form}");
    for ch in "report".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    press(&mut app, KeyCode::Enter);
    let view = settled(&mut app);
    assert_eq!(view.status.outcome, FindOutcome::CompleteFromIndex);
    assert_eq!(
        view.page
            .hits
            .iter()
            .map(|hit| hit.name.as_str())
            .collect::<Vec<_>>(),
        [indexed.file_name().unwrap().to_str().unwrap()]
    );
    let text = screen(&mut app);
    assert!(
        text.contains(&format!("From the locate index · updated {hours} h ago")),
        "{text}"
    );
    assert!(text.contains("1 stale entry"), "{text}");
    assert!(!text.contains("Complete ·"), "{text}");

    // The draft changes after running Find. The action must repeat the earlier criteria.
    press(&mut app, KeyCode::Char('x'));
    for _ in 0..3 {
        press(&mut app, KeyCode::Tab);
    }
    let mut missing = omission_text
        .into_iter()
        .filter(|note| !text.contains(note))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    for width in [150, 73, 50, 38] {
        let results = screen_at_width(&mut app, width);
        for hint in [
            "Enter Jump",
            "f Feed",
            "s Sort",
            "S Reverse",
            "Alt+Left/Right pages",
            "w Search folders instead",
        ] {
            if !results.contains(hint) {
                missing.push(format!("{hint} at {width} columns"));
            }
        }
    }
    assert!(missing.is_empty(), "Missing status or hints: {missing:?}");
    press(&mut app, KeyCode::Char('w'));
    let result = settled(&mut app);
    assert_eq!(result.status.outcome, FindOutcome::Exhausted);
    assert_eq!(result.status.query.unwrap().index, FindIndexMode::Off);
    let mut names = result
        .page
        .hits
        .iter()
        .map(|hit| hit.name.as_str())
        .collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(
        names,
        [indexed, omitted].map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
    );
    assert_eq!(
        fake.calls().query,
        1,
        "the folder retry must never query the index"
    );
}

#[test]
fn find_index_tui_settings_explains_the_index_and_can_reset_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut app =
        open_isolated_app_with_settings(dir.path(), "[find]\nuse_system_index = \"off\"\n");
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_name_index(Arc::new(FakeNameIndex::available(BackendId::Everything)));
    });
    app.open_settings().unwrap();
    for _ in 0..3 {
        press(&mut app, KeyCode::Right);
    }
    for ch in "spotlight".chars() {
        press(&mut app, KeyCode::Char(ch));
    }

    let settings = screen(&mut app);
    let missing = [
        "Fast name search with the system index",
        "Name searches on this computer's drives use the system index when it covers them, and results may miss files changed since the index last updated.",
        "Everything available",
        "0 Reset to default",
    ]
    .into_iter()
    .filter(|text| !settings.contains(text))
    .collect::<Vec<_>>();
    assert!(missing.is_empty(), "Missing Settings text: {missing:?}");
    assert!(screen_at_width(&mut app, 80).contains("index last updated."));

    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char('0'));
    assert!(screen(&mut app).contains("[Use index when possible]"));
}

#[test]
fn find_index_tui_require_refusal_keeps_draft_panes_and_prior_results() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("report.txt"), b"report").unwrap();
    let mut app =
        open_isolated_app_with_settings(dir.path(), "[find]\nuse_system_index = \"off\"\n");
    app.shell.with_workspace_mut(|ws, _| {
        let fake = FakeNameIndex::available(BackendId::Plocate);
        ws.set_name_index(Arc::new(fake));
    });
    app.open_or_resume_search().unwrap();
    screen(&mut app);
    for ch in "report".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    press(&mut app, KeyCode::Enter);
    let prior = settled(&mut app);
    app.shell
        .dispatch_command(quickthorn_api::Command::Execute {
            id: "find.feed_to_listbox".into(),
            args: serde_json::Value::Null,
            binding_chord: None,
        })
        .unwrap();
    let panes = app.workspace_snapshot().unwrap();
    let active = super::pane_snapshot(&panes, panes.active_side);
    let tab = super::find_tab(&active.tabs, active.active_tab).unwrap();
    assert_eq!(tab.listing_kind, Some(ListingKind::FindResults));
    for _ in 0..5 {
        press(&mut app, KeyCode::Tab);
    }
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Char(' '));
    assert!(screen(&mut app).contains("Search method: Index only"));
    let draft = app.search.as_ref().unwrap().drafts.clone();
    press(&mut app, KeyCode::Enter);
    let search = app.search.as_ref().unwrap();
    assert!(matches!(
        search.controls.error.as_ref().map(|error| &error.kind),
        Some(ApiErrorKind::IndexUnavailable {
            reason: FindIndexFallbackReason::CoverageUnknown,
            ..
        })
    ));
    assert_eq!(search.drafts, draft);
    assert_eq!(
        search.last_good.as_ref().unwrap().page.hits,
        prior.page.hits
    );
    assert_eq!(app.workspace_snapshot().unwrap(), panes);
    let text = screen(&mut app);
    assert!(
        text.contains("Index coverage could not be checked"),
        "{text}"
    );
    assert!(text.contains("report.txt"), "{text}");
}
