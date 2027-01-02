use quickthorn_api::{EnumerationPhase, GitAheadBehind, GitMarker, GitScanState, GitWindow, Row};
use ratatui::{backend::TestBackend, buffer::Buffer, layout::Rect, Terminal};

use super::{
    calculate_pane_layout, App, PaneRender, PaneSide, TuiTheme, WindowRequest, WindowResult,
};

fn pane(state: GitScanState, width: u16) -> PaneRender {
    let rows: Vec<_> = ["file", "conflict", "folder", "ignored"]
        .into_iter()
        .map(|name| Row {
            name: name.into(),
            size: 0,
            is_dir: name == "folder",
            is_symlink: false,
            is_hidden: false,
            mtime: None,
            selected: false,
            pending_cut: false,
            dir_size_computed: false,
            dir_size_pending: false,
            is_parent: false,
            match_line: None,
            match_column: None,
            entry_token: None,
            file_color: None,
            content_identity: None,
            entry_kind: None,
        })
        .collect();
    let total = rows.len() as u64;
    PaneRender {
        tab: quickthorn_api::TabId::new(1),
        path: "/fixture".into(),
        filter: None,
        active: true,
        request: WindowRequest {
            offset: 0,
            len: rows.len() as u32,
        },
        scroll_top: 0,
        body_height: calculate_pane_layout(Rect::new(0, 0, width, 14), false)
            .body
            .height,
        catalogue: None,
        tabs: Vec::new(),
        chrome: None,
        summary: None,
        window: Some(WindowResult {
            selection_context: None,
            quick_search: None,
            usage: None,
            svn: None,
            columns: None,
            view_mode: Default::default(),
            timeline: None,
            sections: None,
            thumbnails: None,
            git: Some(Box::new(GitWindow {
                state,
                branch: Some("marker-fixture".into()),
                detached_commit: None,
                ahead_behind: Some(GitAheadBehind {
                    ahead: total,
                    behind: 0,
                }),
                reason: None,
                markers: vec![
                    Some(GitMarker::Change {
                        index: 'M',
                        worktree: '.',
                        conflicted: false,
                    }),
                    Some(GitMarker::Change {
                        index: 'U',
                        worktree: 'U',
                        conflicted: true,
                    }),
                    Some(GitMarker::Folder {
                        changed_descendants: rows.len(),
                    }),
                    Some(GitMarker::Ignored),
                ],
            })),
            initial_read_count: None,
            file_colors_recheck_at: None,
            source_id: 1,
            rows,
            total,
            generation: 1,
            cursor_index: None,
            complete: true,
            enumeration_phase: EnumerationPhase::Complete,
            has_parent_entry: false,
            listing_error: None,
        }),
    }
}

fn paint(app: &App, pane: &PaneRender, theme: &TuiTheme, width: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, 14)).unwrap();
    terminal
        .draw(|frame| app.draw_pane(frame, frame.area(), PaneSide::Left, pane, theme))
        .unwrap();
    terminal.backend().buffer().clone()
}

fn line(buffer: &Buffer, y: u16) -> String {
    (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

#[test]
fn git_markers_render_as_text_and_keep_names_in_narrow_panes() {
    let disk = tempfile::tempdir().unwrap();
    let app = crate::test_support::open_isolated_app(disk.path());
    let theme = TuiTheme::from_choice(quickthorn_api::ThemeChoice::Dark);
    for width in [72, 22] {
        let pane = pane(GitScanState::Current, width);
        let buffer = paint(&app, &pane, &theme, width);
        let body = calculate_pane_layout(buffer.area, false).body;
        let rows = &pane.window.as_ref().unwrap().rows;
        for (index, (row, marker)) in rows
            .iter()
            .zip([
                "M ".into(),
                "!".into(),
                format!("+{}", rows.len()),
                "I".into(),
            ])
            .enumerate()
        {
            let text = line(&buffer, body.y + index as u16);
            assert!(text.contains(&row.name), "{text}");
            assert_eq!(text.contains(&marker), width == 72, "{text}");
        }
    }
}

#[test]
fn git_markers_header_reports_scan_state_and_dim_setting_is_re_read() {
    let disk = tempfile::tempdir().unwrap();
    let app = crate::test_support::open_isolated_app_with_settings(
        disk.path(),
        "version = 1\n[vcs]\ngit = true\n",
    );
    let theme = TuiTheme::from_choice(quickthorn_api::ThemeChoice::Dark);
    let width = 90;
    let mut pane = pane(GitScanState::Stale, width);
    let git = pane.window.as_mut().unwrap().git.as_mut().unwrap();
    let hash = "a897654321234";
    git.branch = None;
    git.detached_commit = Some(hash.into());
    let ahead = git.ahead_behind.unwrap().ahead;
    let buffer = paint(&app, &pane, &theme, width);
    let layout = calculate_pane_layout(buffer.area, false);
    let path = line(&buffer, layout.path.y);
    assert!(path.contains(&format!("detached {}", &hash[..7])), "{path}");
    assert!(path.contains(&format!("ahead {ahead}")), "{path}");
    assert!(path.contains("stale"), "{path}");
    let ignored = layout.body.y + (pane.window.as_ref().unwrap().rows.len() - 1) as u16;
    let x = line(&buffer, ignored).find("ignored").unwrap() as u16;
    assert_eq!(Some(buffer[(x, ignored)].fg), theme.primary.fg);
    app.shell
        .dispatch_command(quickthorn_api::Command::SetGitDimIgnored { enabled: true })
        .unwrap();
    let dimmed = paint(&app, &pane, &theme, width);
    assert_eq!(Some(dimmed[(x, ignored)].fg), theme.muted.fg);
    assert!(line(&dimmed, ignored).contains(" I"));

    for state in [GitScanState::Pending, GitScanState::Unavailable] {
        let git = pane.window.as_mut().unwrap().git.as_mut().unwrap();
        git.state = state;
        git.reason = Some("Git not installed".into());
        let buffer = paint(&app, &pane, &theme, width);
        let path = line(&buffer, layout.path.y);
        assert!(
            path.contains(if state == GitScanState::Pending {
                "pending"
            } else {
                "unavailable (Git not installed)"
            }),
            "{path}"
        );
        assert!(!line(&buffer, ignored).contains(" I"));
    }
}

#[test]
fn git_markers_event_requests_listing_redraw() {
    let disk = tempfile::tempdir().unwrap();
    let mut app = crate::test_support::open_isolated_app(disk.path());
    let tab = app
        .shell
        .with_workspace(|ws, _, _| ws.column(PaneSide::Left).active().id());
    let before = app.query_counts().workspace;
    if app.handle_event(quickthorn_api::Event::GitMarkersChanged { tab, generation: 1 }) {
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
    }
    assert!(app.query_counts().workspace > before);
}

#[test]
fn git_markers_follow_vcs_badge_position_right_and_left() {
    let theme = TuiTheme::from_choice(quickthorn_api::ThemeChoice::Dark);
    let width = 84;
    let pane = pane(GitScanState::Current, width);

    let disk_right = tempfile::tempdir().unwrap();
    let app_right = crate::test_support::open_isolated_app_with_settings(
        disk_right.path(),
        "version = 1\n[vcs]\ngit = true\nbadge_position = \"right\"\n",
    );
    let right_buf = paint(&app_right, &pane, &theme, width);
    let body = calculate_pane_layout(right_buf.area, false).body;
    let right_row = line(&right_buf, body.y);
    assert!(
        right_row.find("M ").unwrap() > right_row.find("file").unwrap(),
        "expected badge right of name: {right_row}"
    );

    let disk_left = tempfile::tempdir().unwrap();
    let app_left = crate::test_support::open_isolated_app_with_settings(
        disk_left.path(),
        "version = 1\n[vcs]\ngit = true\nbadge_position = \"left\"\n",
    );
    let left_buf = paint(&app_left, &pane, &theme, width);
    let left_row = line(&left_buf, body.y);
    assert!(
        left_row.find("M ").unwrap() < left_row.find("file").unwrap(),
        "expected badge left of name: {left_row}"
    );
}

#[test]
fn svn_pane_shows_a_blue_new_folder_and_neutral_descendant_count() {
    let disk = tempfile::tempdir().unwrap();
    let app = crate::test_support::open_isolated_app(disk.path());
    let theme = TuiTheme::from_choice_with_truecolor(quickthorn_api::ThemeChoice::Dark, true);
    let mut pane = pane(GitScanState::Current, 90);
    let window = pane.window.as_mut().unwrap();
    window.git = None;
    window.rows[3].is_dir = true;
    window.svn = Some(Box::new(quickthorn_api::SvnWindow {
        state: GitScanState::Current,
        branch: Some("trunk".into()),
        revision: Some(42),
        repository_url: Some("https://svn.example.com/repo/trunk".into()),
        reason: None,
        markers: vec![
            None,
            None,
            Some(quickthorn_api::SvnMarker::Change {
                content: '?',
                properties: ' ',
                tree_conflicted: false,
            }),
            Some(quickthorn_api::SvnMarker::Folder {
                changed_descendants: 2,
            }),
        ],
    }));
    let buffer = paint(&app, &pane, &theme, 90);
    let path_line = line(&buffer, 1);
    assert!(
        path_line.contains("SVN current · trunk · r42"),
        "expected SVN branch and revision in pane path header: {path_line}"
    );
    let body = calculate_pane_layout(buffer.area, false).body;
    let y = body.y + 2;
    let x = (0..buffer.area.width)
        .find(|&x| buffer[(x, y)].symbol() == "N")
        .expect("new-folder badge");
    assert_eq!(
        Some(buffer[(x, y)].fg),
        theme.file_color(quickthorn_api::FileColorSlot::Blue)
    );
    assert!(line(&buffer, y + 1).contains("+2"));
}
