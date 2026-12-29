//! archive-content-search 2.3: TUI Find screen "Search archives" toggle,
//! max archive depth control, and truthful archive coverage status line.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::str::FromStr;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    ApiError, ApiErrorKind, EnumerationPhase, FindCoverage, FindCriteriaProblem, FindOutcome,
    FindResultHit, FindResultSort, FindResultsPage, FindStatus,
};
use quickthorn_core::Chord;
use ratatui::{backend::TestBackend, Terminal};

use crate::find_controls::{FindControls, FindPage};
use crate::search::{project_search, SearchDrafts, SearchProjectionState, SearchView};

fn build_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in entries {
        let mut header = [0u8; 512];
        let name_bytes = name.as_bytes();
        assert!(name_bytes.len() <= 100, "tar test name fits in 100 bytes");
        header[..name_bytes.len()].copy_from_slice(name_bytes);
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{:011o}\0", data.len());
        header[124..136].copy_from_slice(size_oct.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let checksum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        let chk_str = format!("{checksum:06o}\0 ");
        header[148..156].copy_from_slice(chk_str.as_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            out.extend(std::iter::repeat_n(0u8, 512 - rem));
        }
    }
    out.extend(std::iter::repeat_n(0u8, 1024));
    out
}

#[test]
fn archive_search_controls_toggle_depth_and_submit_roundtrip() {
    let mut controls = FindControls::default();
    let mut drafts = SearchDrafts::default();
    assert!(!controls.criteria.search_archives);
    assert_eq!(
        controls.criteria.max_archive_depth,
        quickthorn_api::FIND_ARCHIVE_DEPTH_DEFAULT
    );
    assert_eq!(controls.draft_option_count(), 0);

    let search_archives_field = controls
        .fields()
        .into_iter()
        .find(|f| controls.field_line(*f).starts_with("Search archives:"))
        .expect("FindControls must expose a Search archives toggle field");
    let archive_depth_field = controls
        .fields()
        .into_iter()
        .find(|f| controls.field_line(*f).starts_with("Max archive depth"))
        .expect("FindControls must expose a Max archive depth field");

    // Toggle on -> draft_option_count increments and submitted draft sets search_archives.
    controls.cycle(search_archives_field, false);
    assert!(controls.criteria.search_archives);
    assert!(controls.field_line(search_archives_field).contains("true"));
    assert_eq!(controls.draft_option_count(), 1);

    // Edit max archive depth to 4 -> submitted draft preserves max_archive_depth: 4.
    let depth_buf = controls
        .text_mut(archive_depth_field)
        .expect("Max archive depth must be editable text");
    depth_buf.clear();
    depth_buf.push('4');

    let submitted = controls.submitted(&drafts).expect("valid archive criteria");
    assert!(submitted.search_archives);
    assert_eq!(submitted.max_archive_depth, 4);

    // Reloading criteria restores both search_archives and the editable depth text.
    let mut reloaded = FindControls::default();
    reloaded.load(submitted.clone(), Vec::new(), &mut drafts);
    assert!(reloaded.criteria.search_archives);
    assert_eq!(reloaded.criteria.max_archive_depth, 4);
    assert!(reloaded.field_line(archive_depth_field).contains('4'));

    // reveal_error focuses the Max archive depth field on the Advanced page.
    reloaded.page = FindPage::Basic;
    reloaded.reveal_error(ApiError {
        kind: ApiErrorKind::InvalidFindCriteria {
            field: "max_archive_depth".into(),
            problem: FindCriteriaProblem::InvalidValue,
        },
        target: Some("max_archive_depth".into()),
        reason: "max_archive_depth must be between 1 and 8".into(),
        action: None,
    });
    assert_eq!(reloaded.page, FindPage::Advanced);
    assert_eq!(reloaded.selected_field(), archive_depth_field);
}

#[test]
fn archive_search_status_line_reports_archive_coverage_skips() {
    let view = SearchView {
        status: FindStatus {
            progress: None,
            session: 1,
            generation: 1,
            total: 1,
            scanned: 5,
            complete: true,
            enumeration_phase: EnumerationPhase::Complete,
            outcome: FindOutcome::Exhausted,
            failure: None,
            current_dir: None,
            query: None,
            coverage: FindCoverage {
                complete: false,
                archives_inspected: 3,
                skipped_archives_encrypted: 1,
                skipped_archives_corrupt: 2,
                skipped_archives_truncated: 1,
                ..Default::default()
            },
        },
        page: FindResultsPage {
            session: 1,
            view_generation: 1,
            filter: String::new(),
            sort: FindResultSort::Discovery,
            descending: false,
            collected: 1,
            filtered: 1,
            offset: 0,
            hits: vec![FindResultHit {
                hit: 0,
                name: "app.toml".into(),
                path: "/work/bundle.zip/conf/app.toml".into(),
                size: 12,
                mtime: None,
                match_line: None,
                match_column: None,
                match_excerpt: None,
                is_dir: false,
                is_hidden: false,
                is_symlink: false,
            }],
            cursor: None,
            complete: true,
            outcome: FindOutcome::Exhausted,
        },
    };

    let projected = project_search(SearchProjectionState::Fresh(&view), 200, 10);
    assert!(
        projected.status.contains("Partial"),
        "expected Partial status, got {:?}",
        projected.status
    );
    assert!(
        projected.status.contains("encrypted archives 1"),
        "expected encrypted archives count, got {:?}",
        projected.status
    );
    assert!(
        projected.status.contains("corrupt archives 2"),
        "expected corrupt archives count, got {:?}",
        projected.status
    );
    assert!(
        projected.status.contains("truncated archives 1"),
        "expected truncated archives count, got {:?}",
        projected.status
    );
}

#[test]
fn archive_search_tui_app_executes_archive_find_from_controls() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("release.tar"),
        build_tar(&[("etc/service.toml", b"port = 8080\n")]),
    )
    .expect("release.tar");
    std::fs::write(dir.path().join("broken.zip"), b"PK\x03\x04corrupt").expect("broken.zip");

    let mut app = crate::test_support::open_isolated_app(dir.path());
    app.handle_chord(Chord::from_str("Alt+F7").expect("Alt+F7"));
    // Switch to Advanced page (Alt+A), locate Search archives, toggle it with Right, submit Enter.
    app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT));
    let mut found = false;
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).expect("terminal");
    for _ in 0..40 {
        terminal
            .draw(|frame| app.draw(frame))
            .expect("draw advanced");
        let buf = terminal.backend().buffer().clone();
        let text: String = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        if text.contains("> Search archives: false") {
            found = true;
            break;
        }
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    }
    assert!(
        found,
        "Advanced page must expose selectable `Search archives:` toggle"
    );
    app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

    let mut final_text = String::new();
    for _ in 0..200 {
        app.handle_events(std::iter::empty());
        terminal.draw(|frame| app.draw(frame)).expect("draw find");
        let buf = terminal.backend().buffer().clone();
        final_text = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        if final_text.contains("service.toml") && final_text.contains("corrupt archives 1") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        final_text.contains("service.toml"),
        "expected matched tar member in TUI Find results:\n{final_text}"
    );
    assert!(
        final_text.contains("corrupt archives 1"),
        "expected corrupt archive coverage in TUI Find status:\n{final_text}"
    );
}
