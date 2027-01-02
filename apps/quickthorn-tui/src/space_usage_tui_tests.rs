use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use quickthorn_api::{
    EnumerationPhase, Row, ThemeChoice, UsageEntry, UsageRunState, UsageState, UsageWindow,
    WindowResult,
};

use super::{
    format_usage_footer, format_usage_footer_with_offset, format_usage_size, pane_footer,
    pane_rows_at_width, PaneRender, WindowRequest,
};
use crate::chord::chord_from_key;
use crate::presentation;
use crate::theme::TuiTheme;

fn make_row(name: &str, size: u64, is_dir: bool, is_symlink: bool) -> Row {
    Row {
        name: name.to_owned(),
        size,
        is_dir,
        is_symlink,
        is_hidden: false,
        mtime: None,
        selected: false,
        pending_cut: false,
        dir_size_computed: is_dir && size > 0,
        dir_size_pending: false,
        is_parent: false,
        match_line: None,
        match_column: None,
        entry_token: None,
        file_color: None,
        content_identity: None,
        entry_kind: None,
    }
}

fn line_text(item: &ratatui::widgets::ListItem<'_>) -> String {
    let mut backend = ratatui::backend::TestBackend::new(120, 1);
    let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
    let list = ratatui::widgets::List::new(vec![item.clone()]);
    terminal
        .draw(|f| f.render_widget(list, f.area()))
        .expect("draw");
    backend = terminal.backend().clone();
    let area = backend.buffer().area;
    (0..area.width)
        .map(|x| backend.buffer()[(x, 0)].symbol())
        .collect::<String>()
        .trim_end()
        .to_owned()
}

#[test]
fn tui_usage_states_and_share_bars_render_at_narrow_and_wide_widths() {
    let theme = TuiTheme::from_choice(ThemeChoice::System);
    let rows = vec![
        make_row("q_dir", 0, true, false),
        make_row("s_dir", 0, true, false),
        make_row("done_dir", 4_200_000_000, true, false),
        make_row("inc_dir", 0, true, false),
        make_row("stale_dir", 0, true, false),
        make_row("link_dir", 0, false, true),
        make_row("big.iso", 2_000_000_000, false, false),
    ];
    let usage = UsageWindow {
        scan: UsageRunState::Finished,
        // 2026-06-01 14:02:00 UTC in ms
        finished_at: Some(1_780_322_520_000),
        detail_retained: true,
        folder: UsageEntry {
            state: UsageState::Done,
            bytes: 10_000_000_000,
            share_bps: Some(10_000),
            approximate: false,
        },
        subfolders_done: 12,
        subfolders_total: 38,
        rows: vec![
            Some(UsageEntry {
                state: UsageState::Queued,
                bytes: 0,
                share_bps: None,
                approximate: false,
            }),
            Some(UsageEntry {
                state: UsageState::Scanning,
                bytes: 1_503_238_553, // ~1.4 GiB
                share_bps: None,
                approximate: false,
            }),
            Some(UsageEntry {
                state: UsageState::Done,
                bytes: 4_509_715_660, // ~4.2 GiB
                share_bps: Some(4_200),
                approximate: false,
            }),
            Some(UsageEntry {
                state: UsageState::Incomplete,
                bytes: 671_088_640, // 640 MiB
                share_bps: Some(700),
                approximate: true,
            }),
            Some(UsageEntry {
                state: UsageState::Stale,
                bytes: 4_509_715_660, // ~4.2 GiB
                share_bps: Some(4_200),
                approximate: true,
            }),
            Some(UsageEntry {
                state: UsageState::Excluded,
                bytes: 0,
                share_bps: None,
                approximate: false,
            }),
            Some(UsageEntry {
                state: UsageState::Done,
                bytes: 2_147_483_648, // 2.0 GiB
                share_bps: Some(2_000),
                approximate: false,
            }),
        ],
    };

    let mut pane = PaneRender {
        tab: quickthorn_api::TabId::new(1),
        path: "/fixture".into(),
        filter: None,
        active: true,
        request: WindowRequest { offset: 0, len: 20 },
        scroll_top: 0,
        body_height: 10,
        catalogue: None,
        tabs: Vec::new(),
        chrome: None,
        summary: None,
        window: Some(WindowResult {
            selection_context: None,
            quick_search: None,
            usage: Some(Box::new(usage.clone())),
            svn: None,
            columns: None,
            view_mode: Default::default(),
            timeline: None,
            sections: None,
            thumbnails: None,
            git: None,
            initial_read_count: None,
            file_colors_recheck_at: None,
            source_id: 1,
            rows: rows.clone(),
            total: rows.len() as u64,
            generation: 1,
            cursor_index: Some(0),
            complete: true,
            enumeration_phase: EnumerationPhase::Complete,
            has_parent_entry: false,
            listing_error: None,
        }),
    };

    // Narrow width (48 cols): text states only, no share bar.
    let narrow: Vec<String> = pane_rows_at_width(&pane, &theme, 48)
        .iter()
        .map(line_text)
        .collect();
    assert!(narrow[0].contains("queued"), "narrow queued: {}", narrow[0]);
    assert!(
        narrow[1].contains("…1.4G"),
        "narrow scanning: {}",
        narrow[1]
    );
    assert!(narrow[2].contains("4.2G"), "narrow done: {}", narrow[2]);
    assert!(
        !narrow[2].contains("42%"),
        "narrow must omit share bar: {}",
        narrow[2]
    );
    assert!(
        narrow[3].contains("≥640M"),
        "narrow incomplete: {}",
        narrow[3]
    );
    assert!(narrow[4].contains("~4.2G"), "narrow stale: {}", narrow[4]);
    assert!(
        narrow[5].contains("excluded"),
        "narrow excluded: {}",
        narrow[5]
    );
    assert!(narrow[6].contains("2.0G"), "narrow file: {}", narrow[6]);

    // Wide width (84 cols): includes share bar `██░░░ 42%` for done/stale/file rows.
    let wide: Vec<String> = pane_rows_at_width(&pane, &theme, 84)
        .iter()
        .map(line_text)
        .collect();
    assert!(
        wide[2].contains("42%") && wide[2].contains('█'),
        "wide done bar: {}",
        wide[2]
    );
    assert!(
        wide[4].contains("~4.2G") && wide[4].contains("42%"),
        "wide stale bar: {}",
        wide[4]
    );
    assert!(
        wide[6].contains("20%") && wide[6].contains('█'),
        "wide file bar: {}",
        wide[6]
    );
    assert!(
        wide[3].contains("≥640M") && wide[3].contains("7%"),
        "incomplete row with approximate share renders share bar: {}",
        wide[3]
    );
    assert!(
        !wide[5].contains('%'),
        "excluded row must not render share bar: {}",
        wide[5]
    );

    // Footer uses local wall time matching desktop's `Date.getHours/getMinutes`.
    let local_offset =
        quickthorn_platform::local_time::local_utc_offset_seconds(1_780_322_520).unwrap_or(0);
    let expected_footer = format_usage_footer_with_offset(&usage, |_| local_offset);
    assert_eq!(format_usage_footer(&usage), expected_footer);
    // Explicit timezone offsets verify positive (CEST +02:00) and negative (EST -05:00) shifts.
    assert_eq!(
        format_usage_footer_with_offset(&usage, |_| 7_200),
        "12 / 38 folders · 9.3G · scanned 16:02"
    );
    assert_eq!(
        format_usage_footer_with_offset(&usage, |_| -18_000),
        "12 / 38 folders · 9.3G · scanned 09:02"
    );
    // Crossing midnight backward wraps via Euclidean remainder (01:30 UTC - 05:00 = 20:30).
    let early_utc = UsageWindow {
        finished_at: Some(1_780_277_400_000), // 2026-06-01 01:30:00 UTC
        ..usage.clone()
    };
    assert_eq!(
        format_usage_footer_with_offset(&early_utc, |_| -18_000),
        "12 / 38 folders · 9.3G · scanned 20:30"
    );

    let footer = pane_footer(&pane, 100);
    assert!(
        footer.contains(&expected_footer) && footer.contains("Free Unknown"),
        "wide pane footer must include full usage summary and Free readout: {footer}"
    );

    // Default 80-col dual-pane widths (40 left, 39 right): must keep BOTH usage
    // progress/status AND Free space within the column budget.
    for width in [39usize, 40] {
        let narrow_footer = pane_footer(&pane, width);
        assert!(
            presentation::width(&narrow_footer) <= width,
            "footer exceeded {width} cells: {narrow_footer:?}"
        );
        assert!(
            narrow_footer.contains("12/38") && narrow_footer.contains("Free Unknown"),
            "narrow ({width}-col) finished footer must keep usage and Free: {narrow_footer:?}"
        );
    }

    // Running scan at 39/40 cols must also keep BOTH running usage and Free space.
    if let Some(win) = pane.window.as_mut() {
        if let Some(u) = win.usage.as_deref_mut() {
            u.scan = UsageRunState::Running;
            u.finished_at = None;
        }
    }
    for width in [39usize, 40] {
        let running_footer = pane_footer(&pane, width);
        assert!(
            presentation::width(&running_footer) <= width,
            "running footer exceeded {width} cells: {running_footer:?}"
        );
        assert!(
            running_footer.contains("12/38")
                && running_footer.contains("scan")
                && running_footer.contains("Free Unknown"),
            "narrow ({width}-col) running footer must keep usage and Free: {running_footer:?}"
        );
    }

    // Direct helper check for `format_usage_size`.
    assert_eq!(
        format_usage_size(&rows[0], usage.rows[0].as_ref(), false),
        "queued"
    );
    assert_eq!(
        format_usage_size(&rows[1], usage.rows[1].as_ref(), false),
        "…1.4G"
    );
    assert_eq!(
        format_usage_size(&rows[3], usage.rows[3].as_ref(), false),
        "≥640M"
    );
    assert_eq!(
        format_usage_size(&rows[4], usage.rows[4].as_ref(), false),
        "~4.2G"
    );
    assert_eq!(
        format_usage_size(&rows[5], usage.rows[5].as_ref(), false),
        "excluded"
    );

    // Chord transcription for Alt+Shift+Enter.
    let chord = chord_from_key(KeyEvent {
        code: KeyCode::Enter,
        modifiers: KeyModifiers::ALT | KeyModifiers::SHIFT,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    })
    .expect("Alt+Shift+Enter chord");
    assert_eq!(chord.to_string(), "Alt+Shift+Enter");
}

#[test]
fn tui_usage_footer_running_and_unretained_and_overscan_alignment() {
    let theme = TuiTheme::from_choice(ThemeChoice::System);
    let running = UsageWindow {
        scan: UsageRunState::Running,
        finished_at: None,
        detail_retained: true,
        folder: UsageEntry {
            state: UsageState::Scanning,
            bytes: 0,
            share_bps: None,
            approximate: false,
        },
        subfolders_done: 3,
        subfolders_total: 10,
        rows: Vec::new(),
    };
    assert_eq!(format_usage_footer(&running), "3 / 10 folders · scanning");

    let cancelled = UsageWindow {
        scan: UsageRunState::Cancelled,
        finished_at: None,
        ..running.clone()
    };
    assert_eq!(
        format_usage_footer(&cancelled),
        "3 / 10 folders · cancelled"
    );

    let unretained = UsageWindow {
        scan: UsageRunState::Finished,
        finished_at: Some(1_780_322_520_000),
        detail_retained: false,
        ..running.clone()
    };
    assert_eq!(
        format_usage_footer_with_offset(&unretained, |_| 0),
        "3 / 10 folders · scanned 14:02 · detail not retained"
    );

    // Overscan alignment: scroll_top = 1 with request.offset = 0 skips row 0,
    // so the first rendered row must read usage.rows[1], not usage.rows[0].
    let rows = vec![
        make_row("first", 0, true, false),
        make_row("second", 0, true, false),
    ];
    let usage = UsageWindow {
        rows: vec![
            Some(UsageEntry {
                state: UsageState::Queued,
                bytes: 0,
                share_bps: None,
                approximate: false,
            }),
            Some(UsageEntry {
                state: UsageState::Excluded,
                bytes: 0,
                share_bps: None,
                approximate: false,
            }),
        ],
        ..unretained
    };
    let pane = PaneRender {
        tab: quickthorn_api::TabId::new(1),
        path: "/fixture".into(),
        filter: None,
        active: true,
        request: WindowRequest { offset: 0, len: 20 },
        scroll_top: 1,
        body_height: 10,
        catalogue: None,
        tabs: Vec::new(),
        chrome: None,
        summary: None,
        window: Some(WindowResult {
            selection_context: None,
            quick_search: None,
            usage: Some(Box::new(usage)),
            svn: None,
            columns: None,
            view_mode: Default::default(),
            timeline: None,
            sections: None,
            thumbnails: None,
            git: None,
            initial_read_count: None,
            file_colors_recheck_at: None,
            source_id: 1,
            rows,
            total: 2,
            generation: 1,
            cursor_index: Some(1),
            complete: true,
            enumeration_phase: EnumerationPhase::Complete,
            has_parent_entry: false,
            listing_error: None,
        }),
    };
    let rendered: Vec<String> = pane_rows_at_width(&pane, &theme, 84)
        .iter()
        .map(line_text)
        .collect();
    assert_eq!(rendered.len(), 1);
    assert!(
        rendered[0].contains("second") && rendered[0].contains("excluded"),
        "overscan row must align with usage.rows[1]: {}",
        rendered[0]
    );
}
