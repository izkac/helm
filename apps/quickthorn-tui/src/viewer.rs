use crate::{presentation, theme::TuiTheme};
use quickthorn_api::{DetectedEncoding, ViewImageFormat, ViewPayload, ViewResult};
use ratatui::text::Span;
use ratatui::{style::Style, text::Line};

/// Shared style and horizontal-clipping parameters for a rendered text row.
pub(crate) struct RowStyleCtx<'a> {
    pub syntax_spans: &'a [quickthorn_api::ViewSyntaxSpan],
    pub match_spans: &'a [quickthorn_api::ViewMatchSpan],
    pub horizontal: u64,
    pub width: u16,
    pub theme: &'a TuiTheme,
}

/// Style core-reported match and syntax spans; match spans take precedence, and
/// clipping counts terminal cells.
pub(crate) fn style_text_matches(
    lines: &mut [Line<'static>],
    result: &ViewResult,
    horizontal: u64,
    width: u16,
    stale: bool,
    theme: &TuiTheme,
) {
    let ViewPayload::Text(window) = &result.payload else {
        return;
    };
    let ctx = RowStyleCtx {
        syntax_spans: &window.spans,
        match_spans: &window.match_spans,
        horizontal,
        width,
        theme,
    };
    let header_rows = if stale { 2 } else { 1 };
    let mut global_offset = 0usize;
    for (index, row) in window.lines.iter().enumerate() {
        let Some(line) = lines.get_mut(index + header_rows) else {
            break;
        };
        let prefix = format!("{}: ", row.line_index.saturating_add(1));
        *line = style_text_row(&prefix, &row.text, global_offset, row.line_index, &ctx);
        global_offset = global_offset
            .saturating_add(row.text.len())
            .saturating_add(1);
    }
}

/// Render a single line with prefix, core syntax spans, optional match spans,
/// and cell-accurate horizontal clipping.
pub(crate) fn style_text_row(
    prefix: &str,
    text: &str,
    global_offset: usize,
    line_index: u64,
    ctx: &RowStyleCtx<'_>,
) -> Line<'static> {
    let mut used = Line::from(prefix).width() as u64;
    let mut skip = ctx.horizontal;
    let mut byte = 0_u64;
    let mut spans = vec![Span::styled(
        presentation::clip(prefix, usize::from(ctx.width), ""),
        ctx.theme.muted,
    )];
    let source = Line::from(text);
    for grapheme in source.styled_graphemes(ctx.theme.primary) {
        let start = byte;
        byte = byte.saturating_add(grapheme.symbol.len() as u64);
        let escaped = presentation::escape(grapheme.symbol);
        let cells = Line::from(escaped.as_str()).width() as u64;
        if skip >= cells && cells > 0 {
            skip -= cells;
            continue;
        }
        if skip > 0 {
            skip = 0;
            continue;
        }
        if used.saturating_add(cells) > u64::from(ctx.width) {
            break;
        }
        used += cells;
        let style = resolve_cell_style(
            global_offset,
            start,
            byte,
            line_index,
            ctx.syntax_spans,
            ctx.match_spans,
            ctx.theme,
        );
        spans.push(Span::styled(escaped, style));
    }
    Line::from(spans)
}

fn resolve_cell_style(
    global_offset: usize,
    start: u64,
    end: u64,
    line_index: u64,
    syntax_spans: &[quickthorn_api::ViewSyntaxSpan],
    match_spans: &[quickthorn_api::ViewMatchSpan],
    theme: &TuiTheme,
) -> Style {
    if let Some(m) = match_spans
        .iter()
        .find(|m| m.line_index == line_index && start < m.byte_end && end > m.byte_start)
    {
        return if m.active {
            theme.selection
        } else {
            theme.warning
        };
    }
    let g_start = global_offset.saturating_add(usize::try_from(start).unwrap_or(usize::MAX));
    let g_end = global_offset.saturating_add(usize::try_from(end).unwrap_or(usize::MAX));
    if let Some(span) = syntax_spans
        .iter()
        .find(|s| g_start < s.end && g_end > s.start)
    {
        return theme.syntax_style(span.kind);
    }
    theme.primary
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewerInputKind {
    Search,
    Line,
}

#[derive(Debug, Clone)]
pub(crate) struct ViewerInput {
    pub target: quickthorn_api::ViewTarget,
    pub kind: ViewerInputKind,
    pub draft: String,
    pub match_case: bool,
    pub regex: bool,
    pub editing: bool,
    pub error: Option<String>,
}

impl ViewerInput {
    pub fn new(target: quickthorn_api::ViewTarget, kind: ViewerInputKind) -> Self {
        Self {
            target,
            kind,
            draft: String::new(),
            match_case: false,
            regex: false,
            editing: true,
            error: None,
        }
    }
}

/// Offsets owned by a viewer presentation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ViewerOffsets {
    /// Offset sent to the core viewer query.
    pub domain: u64,
    /// Column skipped only while drawing the returned payload.
    pub horizontal: u64,
}

impl ViewerOffsets {
    pub(crate) fn row_up(&mut self) {
        self.domain = self.domain.saturating_sub(1);
    }

    pub(crate) fn row_down(&mut self) {
        self.domain = self.domain.saturating_add(1);
    }

    pub(crate) fn page_up(&mut self, rows: u64) {
        self.domain = self.domain.saturating_sub(rows);
    }

    pub(crate) fn page_down(&mut self, rows: u64) {
        self.domain = self.domain.saturating_add(rows);
    }

    pub(crate) fn horizontal_left(&mut self) {
        self.horizontal = self.horizontal.saturating_sub(1);
    }

    pub(crate) fn horizontal_right(&mut self) {
        self.horizontal = self.horizontal.saturating_add(1);
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GotoOffsetError {
    Empty,
    Invalid,
    Overflow,
}

pub(crate) fn parse_goto_offset(input: &str) -> Result<u64, GotoOffsetError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(GotoOffsetError::Empty);
    }
    if !input.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(GotoOffsetError::Invalid);
    }
    input.parse().map_err(|_| GotoOffsetError::Overflow)
}

pub(crate) enum ProjectionState<'a> {
    Fresh(&'a ViewResult),
    Stale {
        last_good: &'a ViewResult,
        error: &'a str,
    },
    Error(&'a str),
    NoPreview,
}

/// Convert one already-bounded API payload into terminal-ready, bounded lines.
pub(crate) fn project_view(
    state: ProjectionState<'_>,
    horizontal_offset: u64,
    width: u16,
    height: u16,
) -> Vec<String> {
    if width == 0 || height == 0 {
        return Vec::new();
    }

    let mut lines = match state {
        ProjectionState::Fresh(result) => project_fresh(result, horizontal_offset),
        ProjectionState::Stale { last_good, error } => {
            let mut lines = vec![format!("STALE: {error}")];
            lines.extend(project_fresh(last_good, horizontal_offset));
            lines
        }
        ProjectionState::Error(error) => vec![format!("ERROR: {error}")],
        ProjectionState::NoPreview => vec!["No preview for selected item".into()],
    };

    lines.truncate(usize::from(height));
    lines
        .into_iter()
        .map(|line| display_columns(&line, 0, u64::from(width)))
        .collect()
}

fn project_fresh(result: &ViewResult, horizontal_offset: u64) -> Vec<String> {
    match &result.payload {
        ViewPayload::Text(window) => {
            let encoding = match result.encoding {
                Some(DetectedEncoding::Utf8) => "utf-8",
                Some(DetectedEncoding::Utf8Lossy) => "utf-8 lossy",
                None => "unknown encoding",
            };
            let mut lines = vec![format!(
                "text / {encoding} | {} | {} bytes",
                result.path.as_str(),
                result.file_size
            )];
            if window.lines.is_empty() {
                lines.push("(empty text payload)".into());
            } else {
                lines.extend(window.lines.iter().map(|line| {
                    let text = display_columns(&line.text, horizontal_offset, u64::MAX);
                    format!("{}: {text}", line.line_index.saturating_add(1))
                }));
            }
            lines
        }
        ViewPayload::Hex(window) => {
            let mut lines = vec![format!(
                "hex | {} | {} bytes",
                result.path.as_str(),
                result.file_size
            )];
            if window.rows.is_empty() {
                lines.push("(empty hex payload)".into());
            } else {
                lines.extend(window.rows.iter().map(|row| {
                    let body = format!("{}  |{}|", row.hex, row.ascii);
                    format!(
                        "{:016x}  {}",
                        row.offset,
                        display_columns(&body, horizontal_offset, u64::MAX)
                    )
                }));
            }
            lines
        }
        ViewPayload::Image(image) => {
            let format = match image.format {
                ViewImageFormat::Png => "PNG",
                ViewImageFormat::Jpeg => "JPEG",
                ViewImageFormat::Gif => "GIF",
                ViewImageFormat::Webp => "WebP",
            };
            vec![
                format!("image | {}", result.path.as_str()),
                format!("format: {format}"),
                format!("dimensions: {} x {}", image.width, image.height),
                format!("file size: {} bytes", result.file_size),
                format!(
                    "preview: {}",
                    if image.preview.is_some() {
                        "available"
                    } else {
                        "unavailable"
                    }
                ),
            ]
        }
    }
}

fn display_columns(text: &str, mut offset: u64, width: u64) -> String {
    let line = Line::from(text);
    let mut used = 0_u64;
    let mut visible = String::new();

    for grapheme in line.styled_graphemes(Style::default()) {
        let grapheme_width = Line::from(grapheme.symbol).width() as u64;
        if grapheme_width == 0 {
            if offset == 0 {
                visible.push_str(grapheme.symbol);
            }
            continue;
        }
        if offset >= grapheme_width {
            offset -= grapheme_width;
            continue;
        }
        if offset != 0 {
            offset = 0;
            continue;
        }
        if used.saturating_add(grapheme_width) > width {
            break;
        }
        visible.push_str(grapheme.symbol);
        used = used.saturating_add(grapheme_width);
    }

    visible
}

#[cfg(test)]
mod tests {
    use quickthorn_api::{
        DetectedEncoding, ResolvedViewerMode, VPathRepr, ViewHexRow, ViewHexWindow,
        ViewImageFormat, ViewImageInfo, ViewPayload, ViewResult, ViewTextLine, ViewTextWindow,
    };

    use super::{
        display_columns, parse_goto_offset, project_view, style_text_matches, GotoOffsetError,
        Line, ProjectionState, TuiTheme, ViewerOffsets,
    };

    #[test]
    fn movement_is_saturating_and_goto_accepts_only_unsigned_decimal() {
        let viewport_rows = 7_u64;
        let mut offsets = ViewerOffsets {
            domain: 2,
            horizontal: 1,
        };

        offsets.row_up();
        assert_eq!(offsets.domain, 1);
        offsets.page_up(viewport_rows);
        assert_eq!(offsets.domain, 0);
        offsets.row_up();
        assert_eq!(offsets.domain, 0);

        offsets.page_down(viewport_rows);
        assert_eq!(offsets.domain, viewport_rows);
        offsets.row_down();
        assert_eq!(offsets.domain, viewport_rows + 1);
        offsets.page_down(0);
        assert_eq!(offsets.domain, viewport_rows + 1);

        offsets.horizontal_left();
        offsets.horizontal_left();
        assert_eq!(offsets.horizontal, 0);
        offsets.horizontal_right();
        assert_eq!(offsets.horizontal, 1);

        offsets.domain = u64::MAX;
        offsets.horizontal = u64::MAX;
        offsets.row_down();
        offsets.page_down(viewport_rows);
        offsets.horizontal_right();
        assert_eq!(offsets.domain, u64::MAX);
        assert_eq!(offsets.horizontal, u64::MAX);

        offsets.reset();
        assert_eq!(offsets, ViewerOffsets::default());

        assert_eq!(parse_goto_offset(" 42 "), Ok(42));
        assert_eq!(parse_goto_offset(""), Err(GotoOffsetError::Empty));
        assert_eq!(parse_goto_offset("   "), Err(GotoOffsetError::Empty));
        assert_eq!(parse_goto_offset("-1"), Err(GotoOffsetError::Invalid));
        assert_eq!(parse_goto_offset("+1"), Err(GotoOffsetError::Invalid));
        assert_eq!(parse_goto_offset("1.0"), Err(GotoOffsetError::Invalid));

        let overflow = format!("{}0", u64::MAX);
        assert_eq!(parse_goto_offset(&overflow), Err(GotoOffsetError::Overflow));
    }

    fn result(payload: ViewPayload, mode: ResolvedViewerMode) -> ViewResult {
        ViewResult {
            path: VPathRepr::new("/fixture/sample.bin"),
            mode,
            encoding: None,
            file_size: 321,
            search: None,
            navigation: None,
            payload,
            document_kind: None,
            rich_preview: None,
        }
    }

    #[test]
    fn projection_text_is_bounded_unicode_safe_and_preserves_line_identity() {
        let first_index = 8_u64;
        let mut view = result(
            ViewPayload::Text(ViewTextWindow {
                lines: vec![
                    ViewTextLine {
                        line_index: first_index,
                        byte_offset: 40,
                        text: "aé中🙂z".into(),
                    },
                    ViewTextLine {
                        line_index: first_index + 1,
                        byte_offset: 52,
                        text: "second line".into(),
                    },
                ],
                spans: Vec::new(),
                match_spans: Vec::new(),
                exhausted: false,
                indexed_lines: 0,
            }),
            ResolvedViewerMode::Text,
        );
        view.encoding = Some(DetectedEncoding::Utf8Lossy);

        let width = 18_u16;
        let height = 3_u16;
        let lines = project_view(ProjectionState::Fresh(&view), 2, width, height);
        assert_eq!(lines.len(), usize::from(height));
        assert!(lines
            .iter()
            .all(|line| line.chars().count() <= usize::from(width)));
        assert!(lines[0].contains("text / utf-8 lossy"));
        assert_eq!(lines[1], format!("{}: 中🙂z", first_index + 1));
        assert_eq!(lines[2], format!("{}: cond line", first_index + 2));

        let past_end = project_view(ProjectionState::Fresh(&view), u64::MAX, width, height);
        assert_eq!(past_end[1], format!("{}: ", first_index + 1));

        view.encoding = Some(DetectedEncoding::Utf8);
        let utf8 = project_view(ProjectionState::Fresh(&view), 0, width, 1);
        assert!(utf8[0].contains("text / utf-8"));
        assert!(!utf8[0].contains("lossy"));
    }

    #[test]
    fn projection_clips_and_scrolls_by_terminal_columns_and_whole_graphemes() {
        let view = result(
            ViewPayload::Text(ViewTextWindow {
                lines: vec![
                    ViewTextLine {
                        line_index: 0,
                        byte_offset: 0,
                        text: "中🙂x".into(),
                    },
                    ViewTextLine {
                        line_index: 1,
                        byte_offset: 8,
                        text: "中e\u{301}🙂x".into(),
                    },
                ],
                spans: Vec::new(),
                match_spans: Vec::new(),
                exhausted: true,
                indexed_lines: 0,
            }),
            ResolvedViewerMode::Text,
        );

        let clipped = project_view(ProjectionState::Fresh(&view), 0, 5, 3);
        assert_eq!(clipped[1], "1: 中");

        let scrolled = project_view(ProjectionState::Fresh(&view), 2, 5, 3);
        assert_eq!(scrolled[2], "2: e\u{301}");
    }

    #[test]
    fn projection_zero_width_grapheme_does_not_consume_horizontal_offset() {
        let text = "\u{200b}abc";

        assert_eq!(display_columns(text, 0, 3), text);
        assert_eq!(display_columns(text, 1, 3), "bc");
    }

    #[test]
    fn projection_hex_and_image_keep_payload_meaning_without_emitting_preview_bytes() {
        let row_offset = 16_u64;
        let hex = result(
            ViewPayload::Hex(ViewHexWindow {
                rows: vec![ViewHexRow {
                    offset: row_offset,
                    hex: "41 00 ff".into(),
                    ascii: "A..".into(),
                }],
            }),
            ResolvedViewerMode::Hex,
        );
        let hex_lines = project_view(ProjectionState::Fresh(&hex), 0, 80, 3);
        assert!(hex_lines[0].contains("hex"));
        assert!(hex_lines[1].contains(&format!("{row_offset:016x}")));
        assert!(hex_lines[1].contains("41 00 ff"));
        assert!(hex_lines[1].contains("A.."));

        let image = result(
            ViewPayload::Image(ViewImageInfo {
                format: ViewImageFormat::Png,
                width: 640,
                height: 480,
                preview: Some(vec![0, 1, 2, 3]),
            }),
            ResolvedViewerMode::Image,
        );
        let image_lines = project_view(ProjectionState::Fresh(&image), 0, 80, 6);
        assert!(image_lines.iter().any(|line| line == "format: PNG"));
        assert!(image_lines
            .iter()
            .any(|line| line == "dimensions: 640 x 480"));
        assert!(image_lines
            .iter()
            .any(|line| line == "file size: 321 bytes"));
        assert!(image_lines.iter().any(|line| line == "preview: available"));
        assert!(!image_lines.iter().any(|line| line.contains("0, 1, 2, 3")));

        let no_preview = result(
            ViewPayload::Image(ViewImageInfo {
                format: ViewImageFormat::Jpeg,
                width: 1,
                height: 1,
                preview: None,
            }),
            ResolvedViewerMode::Image,
        );
        assert!(project_view(ProjectionState::Fresh(&no_preview), 0, 80, 6)
            .iter()
            .any(|line| line == "preview: unavailable"));
    }

    #[test]
    fn projection_distinguishes_empty_stale_error_and_no_preview_states() {
        let empty = result(
            ViewPayload::Text(ViewTextWindow {
                lines: Vec::new(),
                spans: Vec::new(),
                match_spans: Vec::new(),
                exhausted: true,
                indexed_lines: 0,
            }),
            ResolvedViewerMode::Text,
        );
        let fresh = project_view(ProjectionState::Fresh(&empty), 0, 80, 4);
        let stale = project_view(
            ProjectionState::Stale {
                last_good: &empty,
                error: "read failed",
            },
            0,
            80,
            4,
        );
        let error = project_view(ProjectionState::Error("open failed"), 0, 80, 4);
        let no_preview = project_view(ProjectionState::NoPreview, 0, 80, 4);

        assert!(fresh.iter().any(|line| line == "(empty text payload)"));
        let empty_hex = result(
            ViewPayload::Hex(ViewHexWindow { rows: Vec::new() }),
            ResolvedViewerMode::Hex,
        );
        assert!(project_view(ProjectionState::Fresh(&empty_hex), 0, 80, 4)
            .iter()
            .any(|line| line == "(empty hex payload)"));
        assert!(stale[0].contains("STALE"));
        assert!(stale[0].contains("read failed"));
        assert_eq!(error, vec!["ERROR: open failed"]);
        assert_eq!(no_preview, vec!["No preview for selected item"]);

        assert!(project_view(ProjectionState::Fresh(&empty), 0, 0, 4).is_empty());
        assert!(project_view(ProjectionState::Fresh(&empty), 0, 80, 0).is_empty());
    }

    #[test]
    fn syntax_spans_style_tokens_and_preserve_match_precedence_and_clipping() {
        let view = result(
            ViewPayload::Text(ViewTextWindow {
                lines: vec![ViewTextLine {
                    line_index: 0,
                    byte_offset: 0,
                    text: "PORT=4000".into(),
                }],
                spans: vec![
                    quickthorn_api::ViewSyntaxSpan {
                        start: 0,
                        end: 4,
                        kind: quickthorn_api::ViewSyntaxKind::Key,
                    },
                    quickthorn_api::ViewSyntaxSpan {
                        start: 4,
                        end: 5,
                        kind: quickthorn_api::ViewSyntaxKind::Operator,
                    },
                    quickthorn_api::ViewSyntaxSpan {
                        start: 5,
                        end: 9,
                        kind: quickthorn_api::ViewSyntaxKind::Number,
                    },
                ],
                match_spans: vec![quickthorn_api::ViewMatchSpan {
                    line_index: 0,
                    byte_start: 5,
                    byte_end: 9,
                    active: true,
                }],
                exhausted: true,
                indexed_lines: 1,
            }),
            ResolvedViewerMode::Text,
        );
        let theme = TuiTheme::from_choice_with_truecolor(quickthorn_api::ThemeChoice::Dark, false);
        let mut lines = vec![Line::from("header"), Line::from("1: PORT=4000")];
        style_text_matches(&mut lines, &view, 0, 40, false, &theme);
        let styled_spans = &lines[1].spans;
        assert!(
            styled_spans.iter().any(|s| s.content == "P"
                && s.style == theme.syntax_style(quickthorn_api::ViewSyntaxKind::Key)),
            "Key span should use theme syntax_style(Key): {styled_spans:?}"
        );
        assert!(
            styled_spans.iter().any(|s| s.content == "="
                && s.style == theme.syntax_style(quickthorn_api::ViewSyntaxKind::Operator)),
            "Operator span should use theme syntax_style(Operator): {styled_spans:?}"
        );
        assert!(
            styled_spans
                .iter()
                .any(|s| s.content == "4" && s.style == theme.selection),
            "Active match span must take precedence over syntax span: {styled_spans:?}"
        );
    }
}
