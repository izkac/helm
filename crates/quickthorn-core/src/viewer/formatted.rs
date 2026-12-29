//! Bounded pretty-printed, syntax-highlighted preview for JSON, JSONC, and XML.

use quick_xml::events::Event;
use quick_xml::Reader;
use quickthorn_api::{
    DocumentPreview, FormattedTextPreview, PreviewFallback, ViewSyntaxKind, ViewSyntaxSpan,
};

use crate::error::Result;

use super::syntax::{self, LanguageId, SyntaxKind};
use super::ViewerSession;

pub(super) const MAX_FORMATTED_BYTES: u64 = 1024 * 1024;
const MAX_FORMATTED_LINES: usize = 8_192;
const MAX_FORMATTED_DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormattedKind {
    Json,
    Jsonc,
    Xml,
}

pub(super) fn preview(session: &ViewerSession) -> Result<DocumentPreview<FormattedTextPreview>> {
    let Some(kind) = kind_for_session(session) else {
        return Ok(DocumentPreview::RawText(
            PreviewFallback::FormattedTooComplex,
        ));
    };
    if session.file_size() > MAX_FORMATTED_BYTES {
        return Ok(DocumentPreview::RawText(PreviewFallback::FormattedTooLarge));
    }
    let bytes = session.read_text_prefix(MAX_FORMATTED_BYTES + 1)?;
    if bytes.len() as u64 > MAX_FORMATTED_BYTES {
        return Ok(DocumentPreview::RawText(PreviewFallback::FormattedTooLarge));
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(DocumentPreview::RawText(
            PreviewFallback::FormattedInvalidUtf8,
        ));
    };
    Ok(match format_content(kind, text) {
        Ok((lang_id, label, lines)) => build_ready(lang_id, label, lines),
        Err(reason) => DocumentPreview::RawText(reason),
    })
}

fn kind_for_session(session: &ViewerSession) -> Option<FormattedKind> {
    if !session.supports_formatted_preview() {
        return None;
    }
    match session.language() {
        Some(LanguageId::Json) => Some(FormattedKind::Json),
        Some(LanguageId::Jsonc) => Some(FormattedKind::Jsonc),
        Some(LanguageId::Xml) => Some(FormattedKind::Xml),
        _ => None,
    }
}

fn build_ready(
    lang: LanguageId,
    label: &'static str,
    lines: Vec<String>,
) -> DocumentPreview<FormattedTextPreview> {
    if lines.len() > MAX_FORMATTED_LINES {
        return DocumentPreview::RawText(PreviewFallback::FormattedTooComplex);
    }
    let joined = lines.join("\n");
    let spans = syntax::spans_for_text(lang, &joined)
        .into_iter()
        .map(|s| ViewSyntaxSpan {
            start: s.start,
            end: s.end,
            kind: map_syntax_kind(s.kind),
        })
        .collect();
    DocumentPreview::Ready(FormattedTextPreview {
        language: label.to_owned(),
        lines,
        spans,
    })
}

fn map_syntax_kind(kind: SyntaxKind) -> ViewSyntaxKind {
    match kind {
        SyntaxKind::Keyword => ViewSyntaxKind::Keyword,
        SyntaxKind::Comment => ViewSyntaxKind::Comment,
        SyntaxKind::String => ViewSyntaxKind::String,
        SyntaxKind::Number => ViewSyntaxKind::Number,
        SyntaxKind::Key => ViewSyntaxKind::Key,
        SyntaxKind::Type => ViewSyntaxKind::Type,
        SyntaxKind::Operator => ViewSyntaxKind::Operator,
    }
}

fn format_content(
    kind: FormattedKind,
    text: &str,
) -> std::result::Result<(LanguageId, &'static str, Vec<String>), PreviewFallback> {
    match kind {
        FormattedKind::Json => format_json(text),
        FormattedKind::Jsonc => format_jsonc(text),
        FormattedKind::Xml => format_xml(text),
    }
}

fn format_json(
    text: &str,
) -> std::result::Result<(LanguageId, &'static str, Vec<String>), PreviewFallback> {
    let value: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return format_jsonc(text),
    };
    if !json_depth_within(&value, 0) {
        return Err(PreviewFallback::FormattedTooComplex);
    }
    let pretty =
        serde_json::to_string_pretty(&value).map_err(|_| PreviewFallback::FormattedTooComplex)?;
    Ok((
        LanguageId::Json,
        "json",
        pretty.lines().map(str::to_owned).collect(),
    ))
}

fn format_jsonc(
    text: &str,
) -> std::result::Result<(LanguageId, &'static str, Vec<String>), PreviewFallback> {
    let (cleaned, had_comments) = strip_jsonc_comments_and_trailing_commas(text);
    let value: serde_json::Value =
        serde_json::from_str(&cleaned).map_err(|_| PreviewFallback::FormattedInvalidSyntax)?;
    if !json_depth_within(&value, 0) {
        return Err(PreviewFallback::FormattedTooComplex);
    }
    let formatted = if had_comments {
        pretty_jsonc_with_comments(text)?
    } else {
        serde_json::to_string_pretty(&value).map_err(|_| PreviewFallback::FormattedTooComplex)?
    };
    Ok((
        LanguageId::Jsonc,
        "jsonc",
        formatted.lines().map(str::to_owned).collect(),
    ))
}

fn json_depth_within(value: &serde_json::Value, depth: usize) -> bool {
    if depth > MAX_FORMATTED_DEPTH {
        return false;
    }
    match value {
        serde_json::Value::Array(items) => items.iter().all(|v| json_depth_within(v, depth + 1)),
        serde_json::Value::Object(map) => map.values().all(|v| json_depth_within(v, depth + 1)),
        _ => true,
    }
}

fn strip_jsonc_comments_and_trailing_commas(text: &str) -> (String, bool) {
    let bytes = text.as_bytes();
    let mut no_comments = String::with_capacity(text.len());
    let mut had_comments = false;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let end = scan_json_string(bytes, i);
            no_comments.push_str(&text[i..end]);
            i = end;
        } else if bytes[i..].starts_with(b"//") {
            had_comments = true;
            i = skip_to_newline(bytes, i);
        } else if bytes[i..].starts_with(b"/*") {
            had_comments = true;
            i = skip_block_comment(bytes, i);
        } else {
            let ch = text[i..].chars().next().unwrap_or(' ');
            no_comments.push(ch);
            i += ch.len_utf8();
        }
    }
    (strip_trailing_commas(&no_comments), had_comments)
}

fn strip_trailing_commas(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let end = scan_json_string(bytes, i);
            out.push_str(&text[i..end]);
            i = end;
        } else if bytes[i] == b',' && next_non_ws_is_closing(bytes, i + 1) {
            i += 1;
        } else {
            let ch = text[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn pretty_jsonc_with_comments(text: &str) -> std::result::Result<String, PreviewFallback> {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 64);
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        i = step_jsonc_char(text, bytes, i, &mut depth, &mut out)?;
        if out.len() > (MAX_FORMATTED_BYTES as usize) * 2 {
            return Err(PreviewFallback::FormattedTooComplex);
        }
    }
    Ok(out)
}

fn step_jsonc_char(
    text: &str,
    bytes: &[u8],
    i: usize,
    depth: &mut usize,
    out: &mut String,
) -> std::result::Result<usize, PreviewFallback> {
    let b = bytes[i];
    if b.is_ascii_whitespace() {
        return Ok(i + 1);
    }
    if b == b'"' {
        let end = scan_json_string(bytes, i);
        out.push_str(&text[i..end]);
        return Ok(end);
    }
    if bytes[i..].starts_with(b"//") {
        let end = skip_to_newline(bytes, i);
        push_jsonc_comment(out, &text[i..end], *depth);
        return Ok(end);
    }
    if bytes[i..].starts_with(b"/*") {
        let end = skip_block_comment(bytes, i);
        push_jsonc_comment(out, &text[i..end], *depth);
        return Ok(end);
    }
    Ok(push_jsonc_punct(text, bytes, i, depth, out))
}

fn push_jsonc_comment(out: &mut String, comment: &str, depth: usize) {
    if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
        out.push('\n');
        push_indent(out, depth);
    }
    out.push_str(comment.trim_end());
    out.push('\n');
    push_indent(out, depth);
}

fn push_jsonc_punct(
    text: &str,
    bytes: &[u8],
    i: usize,
    depth: &mut usize,
    out: &mut String,
) -> usize {
    match bytes[i] {
        b'{' | b'[' => push_jsonc_open(bytes, i, depth, out),
        b'}' | b']' => push_jsonc_close(bytes[i] as char, i, depth, out),
        b',' => {
            out.push_str(",\n");
            push_indent(out, *depth);
            i + 1
        }
        b':' => {
            out.push_str(": ");
            i + 1
        }
        _ => {
            let ch = text[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i + ch.len_utf8()
        }
    }
}

fn push_jsonc_open(bytes: &[u8], i: usize, depth: &mut usize, out: &mut String) -> usize {
    out.push(bytes[i] as char);
    let next_closes = next_non_ws_byte(bytes, i + 1).is_some_and(|c| c == b'}' || c == b']');
    if !next_closes {
        *depth = depth.saturating_add(1);
        out.push('\n');
        push_indent(out, *depth);
    }
    i + 1
}

fn push_jsonc_close(ch: char, i: usize, depth: &mut usize, out: &mut String) -> usize {
    *depth = depth.saturating_sub(1);
    if !out.ends_with('{') && !out.ends_with('[') {
        trim_trailing_spaces(out);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        push_indent(out, *depth);
    }
    out.push(ch);
    i + 1
}

fn format_xml(
    text: &str,
) -> std::result::Result<(LanguageId, &'static str, Vec<String>), PreviewFallback> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(false);
    let mut state = XmlFormatState::default();
    loop {
        match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(ev) => state.handle_event(ev)?,
            Err(_) => return Err(PreviewFallback::FormattedInvalidSyntax),
        }
        if state.lines.len() > MAX_FORMATTED_LINES {
            return Err(PreviewFallback::FormattedTooComplex);
        }
    }
    if !state.stack.is_empty() || state.lines.is_empty() {
        return Err(PreviewFallback::FormattedInvalidSyntax);
    }
    Ok((LanguageId::Xml, "xml", state.lines))
}

#[derive(Default)]
struct XmlFormatState {
    stack: Vec<String>,
    pending_open: Option<(usize, String)>,
    pending_text: Option<String>,
    lines: Vec<String>,
}

impl XmlFormatState {
    fn handle_event(&mut self, event: Event<'_>) -> std::result::Result<(), PreviewFallback> {
        match event {
            Event::Decl(e) => self.push_wrapped(e.as_ref(), "<?", "?>"),
            Event::Start(e) => self.handle_start(e.as_ref(), e.name().as_ref()),
            Event::Empty(e) => self.push_wrapped(e.as_ref(), "<", "/>"),
            Event::Text(e) => self.handle_text(e.as_ref()),
            Event::GeneralRef(e) => self.handle_general_ref(e.as_ref()),
            Event::End(e) => self.handle_end(e.name().as_ref()),
            Event::Comment(e) => self.push_wrapped(e.as_ref(), "<!--", "-->"),
            Event::CData(e) => self.push_wrapped(e.as_ref(), "<![CDATA[", "]]>"),
            Event::PI(e) => self.push_wrapped(e.as_ref(), "<?", "?>"),
            Event::DocType(_) | Event::Eof => Ok(()),
        }
    }

    fn push_wrapped(
        &mut self,
        bytes: &[u8],
        prefix: &str,
        suffix: &str,
    ) -> std::result::Result<(), PreviewFallback> {
        self.flush_pending();
        let raw = utf8_str(bytes)?;
        self.push_line(self.stack.len(), format!("{prefix}{raw}{suffix}"));
        Ok(())
    }

    fn handle_start(
        &mut self,
        raw_bytes: &[u8],
        name_bytes: &[u8],
    ) -> std::result::Result<(), PreviewFallback> {
        self.flush_pending();
        if self.stack.len() >= MAX_FORMATTED_DEPTH {
            return Err(PreviewFallback::FormattedTooComplex);
        }
        let raw = utf8_str(raw_bytes)?;
        let name = utf8_str(name_bytes)?;
        let depth = self.stack.len();
        self.stack.push(name.to_owned());
        self.pending_open = Some((depth, format!("<{raw}>")));
        Ok(())
    }

    fn handle_text(&mut self, bytes: &[u8]) -> std::result::Result<(), PreviewFallback> {
        let raw = utf8_str(bytes)?;
        if raw.is_empty() {
            return Ok(());
        }
        if self.pending_open.is_some() {
            let slot = self.pending_text.get_or_insert_with(String::new);
            slot.push_str(raw);
            return Ok(());
        }
        self.push_text_lines(self.stack.len(), raw);
        Ok(())
    }

    fn handle_general_ref(&mut self, bytes: &[u8]) -> std::result::Result<(), PreviewFallback> {
        let raw = utf8_str(bytes)?;
        let entity = format!("&{raw};");
        if self.pending_open.is_some() {
            let slot = self.pending_text.get_or_insert_with(String::new);
            slot.push_str(&entity);
        } else {
            self.push_line(self.stack.len(), entity);
        }
        Ok(())
    }

    fn handle_end(&mut self, name_bytes: &[u8]) -> std::result::Result<(), PreviewFallback> {
        let name = utf8_str(name_bytes)?;
        let Some(expected) = self.stack.pop() else {
            return Err(PreviewFallback::FormattedInvalidSyntax);
        };
        if expected != name {
            return Err(PreviewFallback::FormattedInvalidSyntax);
        }
        if let Some((depth, open)) = self.pending_open.take() {
            let text = self.pending_text.take().unwrap_or_default();
            self.push_closed_element(depth, open, name, text);
        } else {
            self.push_line(self.stack.len(), format!("</{name}>"));
        }
        Ok(())
    }

    fn push_closed_element(&mut self, depth: usize, open: String, name: &str, text: String) {
        if !text.contains('\n') && !text.contains('\r') {
            self.push_line(depth, format!("{open}{text}</{name}>"));
            return;
        }
        let trimmed = text.trim();
        if trimmed.is_empty() {
            self.push_line(depth, format!("{open}</{name}>"));
        } else if !trimmed.contains('\n') && !trimmed.contains('\r') {
            self.push_line(depth, format!("{open}{trimmed}</{name}>"));
        } else {
            self.push_line(depth, open);
            self.push_text_lines(depth + 1, trimmed);
            self.push_line(depth, format!("</{name}>"));
        }
    }

    fn flush_pending(&mut self) {
        if let Some((depth, open)) = self.pending_open.take() {
            self.push_line(depth, open);
            if let Some(text) = self.pending_text.take() {
                self.push_text_lines(depth + 1, &text);
            }
        }
    }

    fn push_text_lines(&mut self, depth: usize, text: &str) {
        let normalized = text.replace("\r\n", "\n");
        for piece in normalized.split(['\n', '\r']) {
            let trimmed = piece.trim();
            if !trimmed.is_empty() {
                self.push_single_line(depth, trimmed);
            }
        }
    }

    fn push_line(&mut self, depth: usize, content: String) {
        if !content.contains(['\n', '\r']) {
            self.push_single_line(depth, &content);
            return;
        }
        let normalized = content.replace("\r\n", "\n");
        for (idx, piece) in normalized.split(['\n', '\r']).enumerate() {
            let text = if idx == 0 {
                piece.trim_end()
            } else {
                piece.trim()
            };
            if idx == 0 || !text.is_empty() {
                self.push_single_line(depth + usize::from(idx > 0), text);
            }
        }
    }

    fn push_single_line(&mut self, depth: usize, content: &str) {
        let mut line = String::with_capacity(depth * 2 + content.len());
        push_indent(&mut line, depth);
        line.push_str(content);
        self.lines.push(line);
    }
}

fn utf8_str(bytes: &[u8]) -> std::result::Result<&str, PreviewFallback> {
    std::str::from_utf8(bytes).map_err(|_| PreviewFallback::FormattedInvalidUtf8)
}

fn scan_json_string(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            return i + 1;
        }
        i += 1;
    }
    i
}

fn skip_to_newline(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .position(|&b| b == b'\n')
        .map(|p| from + p)
        .unwrap_or(bytes.len())
}

fn skip_block_comment(bytes: &[u8], from: usize) -> usize {
    if from + 2 >= bytes.len() {
        return bytes.len();
    }
    bytes[from + 2..]
        .windows(2)
        .position(|w| w == b"*/")
        .map(|p| from + 2 + p + 2)
        .unwrap_or(bytes.len())
}

fn next_non_ws_byte(bytes: &[u8], from: usize) -> Option<u8> {
    bytes[from..]
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())
}

fn next_non_ws_is_closing(bytes: &[u8], from: usize) -> bool {
    matches!(next_non_ws_byte(bytes, from), Some(b'}' | b']'))
}

fn push_indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn trim_trailing_spaces(out: &mut String) {
    while out.ends_with(' ') {
        out.pop();
    }
}
