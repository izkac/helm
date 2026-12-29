use quickthorn_api::{
    DocumentPreview, FormattedTextPreview, KeyValueItem, KeyValueKind, KeyValuePreview,
    MarkdownKind, MarkdownNode, Query, QueryResult, TableWindow, ViewSyntaxKind, ViewTarget,
    ViewerDocumentKind, ViewerDocumentPreview,
};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::presentation;
use crate::theme::TuiTheme;
use crate::viewer::{style_text_row, RowStyleCtx, ViewerOffsets};

#[derive(Clone, Copy)]
pub(crate) struct PreviewViewport {
    pub offsets: ViewerOffsets,
    pub width: u16,
    pub rows: u16,
}

pub(crate) fn is_rich_preview(path: &str, rich_preview: Option<ViewerDocumentKind>) -> bool {
    kind_for(path, rich_preview).is_some()
}

#[derive(Clone, Copy)]
enum DocumentKind {
    Markdown,
    Table,
    KeyValue,
    FormattedText,
}

fn kind_for(path: &str, rich_preview: Option<ViewerDocumentKind>) -> Option<DocumentKind> {
    match rich_preview {
        Some(ViewerDocumentKind::Markdown) => return Some(DocumentKind::Markdown),
        Some(ViewerDocumentKind::KeyValue) => return Some(DocumentKind::KeyValue),
        Some(ViewerDocumentKind::FormattedText) => return Some(DocumentKind::FormattedText),
        Some(ViewerDocumentKind::Pdf) => return None,
        None => {}
    }
    match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "md" | "markdown" => Some(DocumentKind::Markdown),
        "csv" | "tsv" => Some(DocumentKind::Table),
        _ => None,
    }
}

enum CachedPreview {
    Markdown(quickthorn_api::MarkdownPreview),
    Table(TableWindow),
    KeyValue(KeyValuePreview),
    FormattedText(FormattedTextPreview),
    RawText(String),
}

pub(crate) enum DocumentDisplay {
    Rendered(Vec<Line<'static>>),
    RawText(String),
}

impl DocumentDisplay {
    pub(crate) fn apply(self, raw_rows: &mut Vec<Line<'static>>) -> Option<String> {
        match self {
            Self::Rendered(rows) => {
                *raw_rows = rows;
                None
            }
            Self::RawText(reason) => Some(reason),
        }
    }
}

#[derive(Default)]
pub(crate) struct DocumentCache {
    answer: Option<(String, Query, CachedPreview)>,
}

impl DocumentCache {
    pub(crate) fn clear(&mut self) {
        self.answer = None;
    }

    pub(crate) fn shows_raw(&self, path: &str) -> bool {
        matches!(&self.answer, Some((cached_path, _, CachedPreview::RawText(_))) if cached_path == path)
    }

    #[cfg(test)]
    pub(crate) fn lines(
        &mut self,
        path: &str,
        target: ViewTarget,
        offsets: ViewerOffsets,
        width: u16,
        rows: u16,
        query: impl FnOnce(Query) -> Result<QueryResult, quickthorn_api::ApiError>,
    ) -> Option<DocumentDisplay> {
        let theme = TuiTheme::from_choice(quickthorn_api::ThemeChoice::System);
        let viewport = PreviewViewport {
            offsets,
            width,
            rows,
        };
        self.lines_with_kind(path, None, target, viewport, &theme, query)
    }

    pub(crate) fn lines_with_kind(
        &mut self,
        path: &str,
        rich_preview: Option<ViewerDocumentKind>,
        target: ViewTarget,
        viewport: PreviewViewport,
        theme: &TuiTheme,
        query: impl FnOnce(Query) -> Result<QueryResult, quickthorn_api::ApiError>,
    ) -> Option<DocumentDisplay> {
        let kind = kind_for(path, rich_preview)?;
        let request = build_preview_request(
            kind,
            target,
            viewport.offsets,
            viewport.width,
            viewport.rows,
        );
        let matches = self
            .answer
            .as_ref()
            .is_some_and(|(cached_path, cached, _)| cached_path == path && cached == &request);
        if !matches {
            let answer = decode_preview_answer(kind, query(request.clone()));
            self.answer = Some((path.into(), request, answer));
        }
        let (_, _, answer) = self.answer.as_ref()?;
        let (display, invalidate) = render_cached_preview(
            answer,
            viewport.offsets,
            viewport.width,
            viewport.rows,
            theme,
        );
        if invalidate {
            self.clear();
        }
        Some(display)
    }
}

fn build_preview_request(
    kind: DocumentKind,
    target: ViewTarget,
    offsets: ViewerOffsets,
    width: u16,
    rows: u16,
) -> Query {
    match kind {
        DocumentKind::Markdown => Query::ViewerDocumentPreview {
            target,
            kind: ViewerDocumentKind::Markdown,
        },
        DocumentKind::KeyValue => Query::ViewerDocumentPreview {
            target,
            kind: ViewerDocumentKind::KeyValue,
        },
        DocumentKind::FormattedText => Query::ViewerDocumentPreview {
            target,
            kind: ViewerDocumentKind::FormattedText,
        },
        DocumentKind::Table => Query::ViewerTableWindow {
            target,
            row_offset: offsets.domain,
            row_len: u32::from(rows.saturating_sub(1).max(1)),
            column_offset: u32::try_from(offsets.horizontal).unwrap_or(u32::MAX),
            column_len: u32::from((width / 12).clamp(1, 8)),
        },
    }
}

fn decode_preview_answer(
    kind: DocumentKind,
    response: Result<QueryResult, quickthorn_api::ApiError>,
) -> CachedPreview {
    match (kind, response) {
        (
            DocumentKind::Markdown,
            Ok(QueryResult::ViewerDocumentPreview(ViewerDocumentPreview::Markdown(
                DocumentPreview::Ready(markdown),
            ))),
        ) => CachedPreview::Markdown(markdown),
        (
            DocumentKind::KeyValue,
            Ok(QueryResult::ViewerDocumentPreview(ViewerDocumentPreview::KeyValue(
                DocumentPreview::Ready(kv),
            ))),
        ) => CachedPreview::KeyValue(kv),
        (
            DocumentKind::FormattedText,
            Ok(QueryResult::ViewerDocumentPreview(ViewerDocumentPreview::FormattedText(
                DocumentPreview::Ready(formatted),
            ))),
        ) => CachedPreview::FormattedText(formatted),
        (
            DocumentKind::Table,
            Ok(QueryResult::ViewerTableWindow(DocumentPreview::Ready(window))),
        ) => CachedPreview::Table(window),
        (
            _,
            Ok(QueryResult::ViewerDocumentPreview(
                ViewerDocumentPreview::Markdown(DocumentPreview::RawText(reason))
                | ViewerDocumentPreview::KeyValue(DocumentPreview::RawText(reason))
                | ViewerDocumentPreview::FormattedText(DocumentPreview::RawText(reason)),
            ))
            | Ok(QueryResult::ViewerTableWindow(DocumentPreview::RawText(reason))),
        ) => CachedPreview::RawText(format!("Preview unavailable ({reason})")),
        (_, Err(error)) => CachedPreview::RawText(format!(
            "Preview unavailable ({})",
            presentation::escape(&error.reason)
        )),
        _ => CachedPreview::RawText("Preview unavailable (unexpected preview response)".into()),
    }
}

fn render_cached_preview(
    answer: &CachedPreview,
    offsets: ViewerOffsets,
    width: u16,
    rows: u16,
    theme: &TuiTheme,
) -> (DocumentDisplay, bool) {
    match answer {
        CachedPreview::Markdown(markdown) => (
            DocumentDisplay::Rendered(markdown_lines(
                &markdown.blocks,
                offsets,
                usize::from(width),
                usize::from(rows),
            )),
            false,
        ),
        CachedPreview::KeyValue(kv) => (
            DocumentDisplay::Rendered(key_value_lines(
                kv,
                offsets,
                usize::from(width),
                usize::from(rows),
                theme,
            )),
            false,
        ),
        CachedPreview::FormattedText(fmt) => (
            DocumentDisplay::Rendered(formatted_text_lines(
                fmt,
                offsets,
                width,
                usize::from(rows),
                theme,
            )),
            false,
        ),
        CachedPreview::Table(window) if !window.exhausted && window.rows.is_empty() => (
            DocumentDisplay::Rendered(vec![Line::from("Indexing table...")]),
            true,
        ),
        CachedPreview::Table(window) => (
            DocumentDisplay::Rendered(table_lines(window, usize::from(width))),
            false,
        ),
        CachedPreview::RawText(reason) => (DocumentDisplay::RawText(reason.clone()), false),
    }
}

fn key_value_lines(
    kv: &KeyValuePreview,
    offsets: ViewerOffsets,
    width: usize,
    rows: usize,
    theme: &TuiTheme,
) -> Vec<Line<'static>> {
    let mut rendered: Vec<Line<'static>> = Vec::new();
    for section in &kv.sections {
        if let Some(title) = &section.title {
            let heading = presentation::clip(&format!("[{title}]"), width, "");
            rendered.push(Line::styled(
                heading,
                theme.syntax_style(ViewSyntaxKind::Type),
            ));
        }
        let max_key = section
            .items
            .iter()
            .filter_map(|item| match item {
                KeyValueItem::Entry { key, .. } => Some(key.chars().count()),
                KeyValueItem::Comment { .. } => None,
            })
            .max()
            .unwrap_or(0)
            .min(32);
        for item in &section.items {
            rendered.push(render_kv_item(item, max_key, width, theme));
        }
    }
    rendered
        .into_iter()
        .skip(usize::try_from(offsets.domain).unwrap_or(usize::MAX))
        .take(rows)
        .collect()
}

fn render_kv_item(
    item: &KeyValueItem,
    key_width: usize,
    width: usize,
    theme: &TuiTheme,
) -> Line<'static> {
    match item {
        KeyValueItem::Comment { text } => Line::styled(
            presentation::clip(&format!("# {text}"), width, ""),
            theme.syntax_style(ViewSyntaxKind::Comment),
        ),
        KeyValueItem::Entry {
            key,
            value,
            value_kind,
            ..
        } => {
            let padded_key = presentation::padded(key, key_width, false);
            let value_text = if value.is_empty() { "(empty)" } else { value };
            let val_style = match value_kind {
                KeyValueKind::Number => theme.syntax_style(ViewSyntaxKind::Number),
                KeyValueKind::Boolean | KeyValueKind::Url => {
                    theme.syntax_style(ViewSyntaxKind::Keyword)
                }
                KeyValueKind::Quoted => theme.syntax_style(ViewSyntaxKind::String),
                KeyValueKind::Empty => theme.syntax_style(ViewSyntaxKind::Comment),
                KeyValueKind::Plain => theme.primary,
            };
            let rest_width = width.saturating_sub(key_width + 3);
            Line::from(vec![
                Span::styled(padded_key, theme.syntax_style(ViewSyntaxKind::Key)),
                Span::styled(" = ", theme.syntax_style(ViewSyntaxKind::Operator)),
                Span::styled(presentation::clip(value_text, rest_width, ""), val_style),
            ])
        }
    }
}

fn formatted_text_lines(
    fmt: &FormattedTextPreview,
    offsets: ViewerOffsets,
    width: u16,
    rows: usize,
    theme: &TuiTheme,
) -> Vec<Line<'static>> {
    let skip_rows = usize::try_from(offsets.domain).unwrap_or(usize::MAX);
    let mut global_offset = 0usize;
    let mut out = Vec::with_capacity(rows.min(fmt.lines.len()));
    let ctx = RowStyleCtx {
        syntax_spans: &fmt.spans,
        match_spans: &[],
        horizontal: offsets.horizontal,
        width,
        theme,
    };
    for (idx, text) in fmt.lines.iter().enumerate() {
        if idx >= skip_rows && out.len() < rows {
            let prefix = format!("{}: ", idx + 1);
            out.push(style_text_row(
                &prefix,
                text,
                global_offset,
                idx as u64,
                &ctx,
            ));
        }
        global_offset = global_offset.saturating_add(text.len()).saturating_add(1);
    }
    out
}

fn markdown_lines(
    blocks: &[MarkdownNode],
    offsets: ViewerOffsets,
    width: usize,
    rows: usize,
) -> Vec<Line<'static>> {
    blocks
        .iter()
        .flat_map(|node| {
            let mut text = String::new();
            write_markdown(node, &mut text);
            let style = if matches!(node.kind, MarkdownKind::Heading { .. }) {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            text.lines()
                .map(|line| (line.to_owned(), style))
                .collect::<Vec<_>>()
        })
        .skip(usize::try_from(offsets.domain).unwrap_or(usize::MAX))
        .take(rows)
        .map(|(line, style)| {
            let line = presentation::pan(
                &line,
                usize::try_from(offsets.horizontal).unwrap_or(usize::MAX),
            );
            Line::styled(presentation::clip(&line, width, ""), style)
        })
        .collect()
}

fn write_markdown(node: &MarkdownNode, output: &mut String) {
    match &node.kind {
        MarkdownKind::Text { text } | MarkdownKind::Code { text } => output.push_str(text),
        MarkdownKind::Break => output.push('\n'),
        MarkdownKind::Rule => output.push_str("----"),
        _ => {
            if matches!(node.kind, MarkdownKind::ListItem) {
                output.push_str("* ");
            }
            if matches!(node.kind, MarkdownKind::BlockQuote) {
                output.push_str("> ");
            }
            for child in &node.children {
                write_markdown(child, output);
            }
            match node.kind {
                MarkdownKind::ListItem | MarkdownKind::TableRow | MarkdownKind::TableHead => {
                    output.push('\n');
                }
                MarkdownKind::TableCell => output.push_str(" | "),
                _ => {}
            }
        }
    }
}

fn table_lines(window: &TableWindow, width: usize) -> Vec<Line<'static>> {
    let columns = window
        .rows
        .iter()
        .map(Vec::len)
        .chain(window.header.iter().map(Vec::len))
        .max()
        .unwrap_or(0);
    if columns == 0 {
        return vec![Line::from("No rows in this table window")];
    }
    let cell_width = (width.saturating_sub((columns - 1) * 3) / columns).max(1);
    let format_row = |cells: &[String]| {
        let cells = cells
            .iter()
            .map(|cell| presentation::padded(cell, cell_width, false));
        cells.collect::<Vec<_>>().join(" | ")
    };
    window
        .header
        .iter()
        .map(|row| {
            Line::styled(
                format_row(row),
                Style::default().add_modifier(Modifier::BOLD),
            )
        })
        .chain(window.rows.iter().map(|row| Line::from(format_row(row))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn rich_review_reuses_a_query_error_until_request_path_or_session_changes() {
        let mut cache = DocumentCache::default();
        let calls = Cell::new(0);
        let query = |_| {
            calls.set(calls.get() + 1);
            Err(quickthorn_api::ApiError {
                kind: quickthorn_api::ApiErrorKind::Ops,
                target: None,
                reason: "fixture unreadable".into(),
                action: None,
            })
        };
        let offsets = ViewerOffsets::default();

        for _ in 0..4 {
            let _ = cache.lines("/table.csv", ViewTarget::View, offsets, 80, 12, query);
        }
        assert_eq!(calls.get(), 1, "redraws must reuse a hard failure");
        let next_row = ViewerOffsets {
            domain: 1,
            ..offsets
        };
        let _ = cache.lines("/table.csv", ViewTarget::View, next_row, 80, 12, query);
        let _ = cache.lines("/new.csv", ViewTarget::View, next_row, 80, 12, query);
        cache.clear();
        let _ = cache.lines("/new.csv", ViewTarget::View, next_row, 80, 12, query);
        assert_eq!(calls.get(), 4, "a new request, path, or session retries");
    }

    #[test]
    fn rich_review_resumes_indexing_then_reuses_the_landed_table_window() {
        let mut cache = DocumentCache::default();
        let calls = Cell::new(0);
        let query = |_| {
            calls.set(calls.get() + 1);
            Ok(QueryResult::ViewerTableWindow(DocumentPreview::Ready(
                TableWindow {
                    delimiter: ',',
                    row_offset: 40_000,
                    column_offset: 0,
                    header: None,
                    rows: if calls.get() == 1 {
                        Vec::new()
                    } else {
                        vec![vec!["landed".into()]]
                    },
                    total_columns: 1,
                    indexed_rows: 50_000,
                    exhausted: false,
                },
            )))
        };
        let offsets = ViewerOffsets {
            domain: 40_000,
            ..ViewerOffsets::default()
        };
        for _ in 0..4 {
            let _ = cache.lines("/table.csv", ViewTarget::QuickView, offsets, 80, 12, query);
        }
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn key_value_and_formatted_previews_render_and_fall_back() {
        assert!(is_rich_preview("/.env", Some(ViewerDocumentKind::KeyValue)));
        assert!(is_rich_preview(
            "/pkg.json",
            Some(ViewerDocumentKind::FormattedText)
        ));
        let mut cache = DocumentCache::default();
        let theme = crate::theme::TuiTheme::from_choice_with_truecolor(
            quickthorn_api::ThemeChoice::Dark,
            false,
        );
        let vp = PreviewViewport {
            offsets: ViewerOffsets::default(),
            width: 80,
            rows: 12,
        };
        let kv_display = cache.lines_with_kind(
            "/.env",
            Some(ViewerDocumentKind::KeyValue),
            ViewTarget::QuickView,
            vp,
            &theme,
            |_| {
                Ok(QueryResult::ViewerDocumentPreview(
                    ViewerDocumentPreview::KeyValue(DocumentPreview::Ready(sample_kv_preview())),
                ))
            },
        );
        let Some(DocumentDisplay::Rendered(kv_lines)) = kv_display else {
            panic!("expected rendered key-value lines");
        };
        let joined: String = kv_lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("[app]") && joined.contains("dev mode"));
        assert!(joined.contains("PORT") && joined.contains("4000"));

        let fmt_ready = cache.lines_with_kind(
            "/pkg.json",
            Some(ViewerDocumentKind::FormattedText),
            ViewTarget::View,
            vp,
            &theme,
            |_| {
                Ok(QueryResult::ViewerDocumentPreview(
                    ViewerDocumentPreview::FormattedText(DocumentPreview::Ready(
                        FormattedTextPreview {
                            language: "json".into(),
                            lines: vec!["{".into(), "  \"port\": 4000".into(), "}".into()],
                            spans: vec![quickthorn_api::ViewSyntaxSpan {
                                start: 4,
                                end: 10,
                                kind: ViewSyntaxKind::Key,
                            }],
                        },
                    )),
                ))
            },
        );
        let Some(DocumentDisplay::Rendered(fmt_lines)) = fmt_ready else {
            panic!("expected rendered formatted-text lines");
        };
        assert!(fmt_lines[1].to_string().contains("\"port\": 4000"));
        assert!(fmt_lines[1]
            .spans
            .iter()
            .any(|s| s.style == theme.syntax_style(ViewSyntaxKind::Key)));

        let fmt_fallback = cache.lines_with_kind(
            "/big.json",
            Some(ViewerDocumentKind::FormattedText),
            ViewTarget::View,
            vp,
            &theme,
            |_| {
                Ok(QueryResult::ViewerDocumentPreview(
                    ViewerDocumentPreview::FormattedText(DocumentPreview::RawText(
                        quickthorn_api::PreviewFallback::FormattedTooLarge,
                    )),
                ))
            },
        );
        assert!(
            matches!(fmt_fallback, Some(DocumentDisplay::RawText(msg)) if msg.contains("formatted-too-large"))
        );
    }

    fn sample_kv_preview() -> quickthorn_api::KeyValuePreview {
        quickthorn_api::KeyValuePreview {
            format: quickthorn_api::KeyValueFormat::Dotenv,
            sections: vec![quickthorn_api::KeyValueSection {
                title: Some("app".into()),
                items: vec![
                    quickthorn_api::KeyValueItem::Comment {
                        text: "dev mode".into(),
                    },
                    quickthorn_api::KeyValueItem::Entry {
                        line: 2,
                        key: "PORT".into(),
                        value: "4000".into(),
                        value_kind: quickthorn_api::KeyValueKind::Number,
                    },
                ],
            }],
        }
    }
}
