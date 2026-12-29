//! Best-effort window-local syntax detection and scanning for developer text files.

mod detect;
mod languages;
mod scan;

#[cfg(test)]
mod tests;

pub(crate) use detect::{detect_filename, detect_shebang, LanguageId};

use super::text::TextLine;

/// Span kind (advisory; no theme).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxKind {
    Keyword,
    Comment,
    String,
    /// Numeric literal (integer or simple decimal).
    Number,
    /// Config/object/attribute key or property name.
    Key,
    /// Type name, section header, markup tag, or diff hunk header.
    Type,
    /// Assignment/delimiter operator, diff marker, or log severity marker.
    Operator,
}

/// Byte offsets into the **concatenated window text** (lines joined with `\n`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxSpan {
    pub start: usize,
    pub end: usize,
    pub kind: SyntaxKind,
}

/// Produce spans for a detected language over the visible text window.
pub(super) fn spans_for_window(
    language: Option<LanguageId>,
    lines: &[TextLine],
) -> Vec<SyntaxSpan> {
    let Some(lang) = language else {
        return Vec::new();
    };
    let mut joined = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            joined.push('\n');
        }
        joined.push_str(&line.text);
    }
    spans_for_text(lang, &joined)
}

/// Produce spans for a detected language over already-joined `\n`-delimited text.
pub(super) fn spans_for_text(language: LanguageId, text: &str) -> Vec<SyntaxSpan> {
    let spec = languages::spec_for(language);
    let mut spans = scan::scan_text(spec, text);
    spans.sort_by_key(|s| (s.start, s.end));
    spans
}
