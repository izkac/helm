//! Bounded structured key-value preview for `.env`, `.ini`, `.properties`, and `.editorconfig`.

use quickthorn_api::{
    DocumentPreview, KeyValueFormat, KeyValueItem, KeyValueKind, KeyValuePreview, KeyValueSection,
    PreviewFallback,
};

use crate::error::Result;

use super::syntax::LanguageId;
use super::ViewerSession;

pub(super) const MAX_KEY_VALUE_BYTES: u64 = 1024 * 1024;
const MAX_KEY_VALUE_ITEMS: usize = 4_096;

const URL_PREFIXES: &[&str] = &[
    "http://",
    "https://",
    "mongodb://",
    "mongodb+srv://",
    "postgres://",
    "postgresql://",
    "mysql://",
    "redis://",
    "rediss://",
    "amqp://",
    "amqps://",
    "ws://",
    "wss://",
    "ftp://",
    "sftp://",
];

pub(super) fn preview(session: &ViewerSession) -> Result<DocumentPreview<KeyValuePreview>> {
    let Some(format) = format_for_language(session.language()) else {
        return Ok(DocumentPreview::RawText(
            PreviewFallback::KeyValueTooComplex,
        ));
    };
    if session.file_size() > MAX_KEY_VALUE_BYTES {
        return Ok(DocumentPreview::RawText(PreviewFallback::KeyValueTooLarge));
    }
    let bytes = session.read_text_prefix(MAX_KEY_VALUE_BYTES + 1)?;
    if bytes.len() as u64 > MAX_KEY_VALUE_BYTES {
        return Ok(DocumentPreview::RawText(PreviewFallback::KeyValueTooLarge));
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(DocumentPreview::RawText(
            PreviewFallback::KeyValueInvalidUtf8,
        ));
    };
    Ok(match parse_key_value(format, text) {
        Some(preview) => DocumentPreview::Ready(preview),
        None => DocumentPreview::RawText(PreviewFallback::KeyValueTooComplex),
    })
}

fn format_for_language(language: Option<LanguageId>) -> Option<KeyValueFormat> {
    match language {
        Some(LanguageId::Dotenv) => Some(KeyValueFormat::Dotenv),
        Some(LanguageId::Ini) => Some(KeyValueFormat::Ini),
        Some(LanguageId::Properties) => Some(KeyValueFormat::Properties),
        _ => None,
    }
}

fn parse_key_value(format: KeyValueFormat, text: &str) -> Option<KeyValuePreview> {
    let mut sections: Vec<KeyValueSection> = Vec::new();
    let mut current = KeyValueSection {
        title: None,
        items: Vec::new(),
    };
    let mut item_count = 0usize;

    for (idx, raw_line) in text.split('\n').enumerate() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(title) = parse_section_header(format, trimmed) {
            if current.title.is_some() || !current.items.is_empty() {
                sections.push(current);
            }
            current = KeyValueSection {
                title: Some(title.to_owned()),
                items: Vec::new(),
            };
            continue;
        }
        let item = parse_line_item(format, (idx as u64) + 1, trimmed)?;
        item_count += 1;
        if item_count > MAX_KEY_VALUE_ITEMS {
            return None;
        }
        current.items.push(item);
    }

    if current.title.is_some() || !current.items.is_empty() || sections.is_empty() {
        sections.push(current);
    }
    Some(KeyValuePreview { format, sections })
}

fn parse_section_header(format: KeyValueFormat, trimmed: &str) -> Option<&str> {
    if format != KeyValueFormat::Ini {
        return None;
    }
    let inner = trimmed.strip_prefix('[')?.strip_suffix(']')?.trim();
    (!inner.is_empty()).then_some(inner)
}

fn parse_line_item(format: KeyValueFormat, line_no: u64, trimmed: &str) -> Option<KeyValueItem> {
    if let Some(comment) = strip_comment_prefix(format, trimmed) {
        return Some(KeyValueItem::Comment {
            text: comment.to_owned(),
        });
    }
    let body = if format == KeyValueFormat::Dotenv {
        trimmed
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(trimmed)
    } else {
        trimmed
    };
    let allow_colon = matches!(format, KeyValueFormat::Ini | KeyValueFormat::Properties);
    let delim = find_delimiter(body, allow_colon)?;
    let key = body[..delim].trim();
    if key.is_empty() {
        return None;
    }
    let raw_val = body[delim + 1..].trim();
    let value = strip_inline_comment(format, raw_val);
    let value_kind = classify_value(value);
    Some(KeyValueItem::Entry {
        line: line_no,
        key: key.to_owned(),
        value: value.to_owned(),
        value_kind,
    })
}

fn strip_comment_prefix(format: KeyValueFormat, trimmed: &str) -> Option<&str> {
    if let Some(rest) = trimmed.strip_prefix('#') {
        return Some(rest.trim());
    }
    if format == KeyValueFormat::Ini {
        if let Some(rest) = trimmed.strip_prefix(';') {
            return Some(rest.trim());
        }
    }
    None
}

fn find_delimiter(body: &str, allow_colon: bool) -> Option<usize> {
    body.bytes()
        .position(|b| b == b'=' || (allow_colon && b == b':'))
}

fn strip_inline_comment(format: KeyValueFormat, raw: &str) -> &str {
    let bytes = raw.as_bytes();
    if bytes.is_empty() {
        return raw;
    }
    let first = bytes[0];
    if matches!(first, b'"' | b'\'' | b'`') {
        if let Some(end) = find_closing_quote(bytes, first) {
            return &raw[..end];
        }
        return raw;
    }
    let cut = (1..bytes.len()).find(|&i| {
        let is_comment = bytes[i] == b'#' || (format == KeyValueFormat::Ini && bytes[i] == b';');
        is_comment && bytes[i - 1].is_ascii_whitespace()
    });
    match cut {
        Some(pos) => raw[..pos].trim_end(),
        None => raw,
    }
}

fn find_closing_quote(bytes: &[u8], quote: u8) -> Option<usize> {
    let mut i = 1usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

fn classify_value(value: &str) -> KeyValueKind {
    if value.is_empty() {
        return KeyValueKind::Empty;
    }
    if is_wrapped_quoted(value) {
        return KeyValueKind::Quoted;
    }
    if matches!(
        value.to_ascii_lowercase().as_str(),
        "true" | "false" | "yes" | "no" | "on" | "off"
    ) {
        return KeyValueKind::Boolean;
    }
    if is_number(value) {
        return KeyValueKind::Number;
    }
    let lower = value.to_ascii_lowercase();
    if URL_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return KeyValueKind::Url;
    }
    KeyValueKind::Plain
}

fn is_wrapped_quoted(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2
        && matches!(bytes[0], b'"' | b'\'' | b'`')
        && bytes[bytes.len() - 1] == bytes[0]
}

fn is_number(value: &str) -> bool {
    let s = value.strip_prefix('-').unwrap_or(value);
    !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && s.bytes().any(|b| b.is_ascii_digit())
        && s.bytes().filter(|&b| b == b'.').count() <= 1
}
