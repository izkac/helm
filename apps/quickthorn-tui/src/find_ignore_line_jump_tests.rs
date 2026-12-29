use crate::find_controls::FindControls;
use crate::search::{project_search, SearchDrafts, SearchProjectionState, SearchView};
use serde_json::json;

use super::{FeedOutcome, SearchFocus, UiMode};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{backend::TestBackend, Terminal};

#[test]
fn find_ignore_toggle_can_be_submitted_and_restored() {
    let mut controls = FindControls::default();
    let mut drafts = SearchDrafts::default();
    assert!(!controls.criteria.skip_git_ignored);
    let toggle = controls
        .fields()
        .into_iter()
        .find(|field| {
            controls
                .field_line(*field)
                .starts_with("Skip Git-ignored entries")
        })
        .expect("Git ignore control");
    controls.cycle(toggle, false);
    let submitted = controls.submitted(&drafts).expect("valid criteria");
    assert!(submitted.skip_git_ignored);
    let mut restored = FindControls::default();
    restored.load(submitted, Vec::new(), &mut drafts);
    assert!(restored.criteria.skip_git_ignored);
}

#[test]
fn find_ignore_projection_shows_positions_and_coverage() {
    let view = SearchView {
        status: serde_json::from_value(json!({
            "session":1,"generation":1,"total":1,"scanned":3,"complete":true,
            "enumeration_phase":"Complete","outcome":"exhausted",
            "coverage":{"complete":true,"skipped_git_ignored":1,
                "roots":[{"state":"complete","git_ignore":"outside_worktree"},
                         {"state":"complete","git_ignore":"non_local"}]}
        }))
        .expect("status fixture"),
        page: serde_json::from_value(json!({
            "session":1,"view_generation":1,"filter":"","sort":"discovery",
            "descending":false,"collected":1,"filtered":1,"offset":0,"complete":true,
            "outcome":"exhausted","hits":[{"hit":0,"name":"hit.txt","path":"/hit.txt",
                "size":12,"is_dir":false,"is_symlink":false,"is_hidden":false,
                "match_line":2,"match_column":3}]
        }))
        .expect("hits fixture"),
    };
    let projection = project_search(SearchProjectionState::Fresh(&view), 200, 10);
    assert!(projection.rows[0].contains("2:3"));
    assert!(
        projection.status.contains("Git-ignored: 1"),
        "{projection:?}"
    );
    assert!(
        projection.status.contains("outside a Git worktree"),
        "{projection:?}"
    );
    assert!(projection.status.contains("non-local"), "{projection:?}");
}

#[test]
fn find_ignore_f3_lands_at_the_content_match_in_the_tui_viewer() {
    let root = tempfile::tempdir().expect("search root");
    let prefix = "first\nsecond\n  ";
    std::fs::write(root.path().join("hit.txt"), format!("{prefix}needle\n"))
        .expect("search fixture");
    let mut app = crate::test_support::open_isolated_app(root.path());
    let mut terminal = Terminal::new(TestBackend::new(120, 25)).expect("terminal");
    open_find_match(&mut app, &mut terminal);
    let expected = u64::try_from(prefix.lines().count() - 1).expect("line fits");
    assert_eq!(
        app.viewer.as_ref().expect("viewer").offsets.domain,
        expected
    );
}

fn open_find_match(app: &mut super::App, terminal: &mut Terminal<TestBackend>) {
    app.open_search_form().expect("open Find");
    app.search.as_mut().expect("Find state").drafts.content = "needle".into();
    terminal.draw(|frame| app.draw(frame)).expect("draw Find");
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    for _ in 0..200 {
        app.handle_events(std::iter::empty());
        if app
            .search
            .as_ref()
            .and_then(|search| search.last_good.as_ref())
            .is_some_and(|view| view.page.complete && view.page.collected == 1)
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    app.search.as_mut().expect("Find state").focus = SearchFocus::Results;
    app.handle_key(KeyEvent::from(KeyCode::Home));
    assert_eq!(
        app.handle_key(KeyEvent::from(KeyCode::F(3))),
        FeedOutcome::Executed {
            id: "view.open".into()
        }
    );
    assert_eq!(app.mode(), &UiMode::Viewer);
}

#[test]
fn find_ignore_f3_renders_the_raw_markdown_and_csv_match() {
    for (name, source, needle) in [
        (
            "hit.md",
            "# Heading\n\n## Section\n\n**source needle**\n",
            "**source needle**",
        ),
        (
            "hit.csv",
            "name,value\nfirst,\"a\n\nb\"\nsource needle,42\n",
            "source needle,42",
        ),
        (
            "first.md",
            "# needle at line one\n\n## Section\n",
            "# needle at line one",
        ),
    ] {
        let root = tempfile::tempdir().expect("search root");
        std::fs::write(root.path().join(name), source).expect("search fixture");
        let mut app = crate::test_support::open_isolated_app(root.path());
        let mut terminal = Terminal::new(TestBackend::new(120, 25)).expect("terminal");
        open_find_match(&mut app, &mut terminal);
        terminal.draw(|frame| app.draw(frame)).expect("draw viewer");
        let buffer = terminal.backend().buffer();
        let rows: Vec<String> = buffer
            .content()
            .chunks(usize::from(buffer.area.width))
            .map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect();
        assert!(
            rows.iter().any(|row| row.contains(needle)),
            "{name}: {rows:?}"
        );
        assert!(app.full_raw, "{name}");
    }
}
