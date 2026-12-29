//! Single-pass, window-local scanners for each language family.

use super::languages::{CommentStyle, LanguageSpec, ScanMode};
use super::{SyntaxKind, SyntaxSpan};

pub(super) fn scan_text(spec: &LanguageSpec, text: &str) -> Vec<SyntaxSpan> {
    let mut out = Vec::new();
    match spec.mode {
        ScanMode::Markdown => scan_markdown(text, &mut out),
        ScanMode::Diff => scan_diff(text, &mut out),
        ScanMode::Log => scan_log(text, &mut out),
        ScanMode::KeyValue => scan_key_value(spec, text, &mut out),
        ScanMode::Ignore => scan_ignore(text, &mut out),
        ScanMode::Markup => scan_markup(text, &mut out),
        ScanMode::Code => scan_code(spec, text, &mut out),
    }
    out
}

fn push(out: &mut Vec<SyntaxSpan>, start: usize, end: usize, kind: SyntaxKind) {
    if start < end {
        out.push(SyntaxSpan { start, end, kind });
    }
}

fn scan_markdown(text: &str, out: &mut Vec<SyntaxSpan>) {
    let mut offset = 0usize;
    for line in text.split('\n') {
        let trimmed = line.trim_start();
        let lead = line.len() - trimmed.len();
        if trimmed.starts_with('#') {
            push(out, offset + lead, offset + line.len(), SyntaxKind::Keyword);
        } else if trimmed.starts_with("```") {
            push(out, offset + lead, offset + line.len(), SyntaxKind::Type);
        } else {
            scan_inline_backticks(line, offset, out);
        }
        offset += line.len() + 1;
    }
}

fn scan_inline_backticks(line: &str, base: usize, out: &mut Vec<SyntaxSpan>) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            if let Some(rel) = line[i + 1..].find('`') {
                let end = i + 1 + rel + 1;
                push(out, base + i, base + end, SyntaxKind::String);
                i = end;
                continue;
            }
        }
        i += 1;
    }
}

fn scan_diff(text: &str, out: &mut Vec<SyntaxSpan>) {
    let mut offset = 0usize;
    for line in text.split('\n') {
        if line.starts_with("@@") {
            push(out, offset, offset + line.len(), SyntaxKind::Type);
        } else if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff ") {
            push(out, offset, offset + line.len(), SyntaxKind::Keyword);
        } else if line.starts_with('+') || line.starts_with('-') {
            push(out, offset, offset + 1, SyntaxKind::Operator);
        }
        offset += line.len() + 1;
    }
}

fn scan_ignore(text: &str, out: &mut Vec<SyntaxSpan>) {
    let mut offset = 0usize;
    for line in text.split('\n') {
        let trimmed = line.trim_start();
        let lead = line.len() - trimmed.len();
        if trimmed.starts_with('#') {
            push(out, offset + lead, offset + line.len(), SyntaxKind::Comment);
        } else {
            if trimmed.starts_with('!') {
                push(out, offset + lead, offset + lead + 1, SyntaxKind::Operator);
            }
            scan_ignore_tokens(line, offset, out);
        }
        offset += line.len() + 1;
    }
}

fn scan_ignore_tokens(line: &str, base: usize, out: &mut Vec<SyntaxSpan>) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'@' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            let start = i;
            i += 1;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            push(out, base + start, base + i, SyntaxKind::Type);
        } else {
            i += 1;
        }
    }
}

fn scan_key_value(spec: &LanguageSpec, text: &str, out: &mut Vec<SyntaxSpan>) {
    let mut offset = 0usize;
    for line in text.split('\n') {
        scan_key_value_line(spec, line, offset, out);
        offset += line.len() + 1;
    }
}

fn scan_key_value_line(spec: &LanguageSpec, line: &str, base: usize, out: &mut Vec<SyntaxSpan>) {
    let trimmed = line.trim_start();
    let lead = line.len() - trimmed.len();
    if trimmed.is_empty() {
        return;
    }
    if trimmed.starts_with('#')
        || (spec.comments == CommentStyle::SemicolonOrHash && trimmed.starts_with(';'))
    {
        push(out, base + lead, base + line.len(), SyntaxKind::Comment);
        return;
    }
    if trimmed.starts_with('[') && trimmed.trim_end().ends_with(']') {
        let end = line.trim_end().len();
        push(out, base + lead, base + end, SyntaxKind::Type);
        return;
    }
    let key_start = if let Some(after) = trimmed.strip_prefix("export ") {
        push(out, base + lead, base + lead + 6, SyntaxKind::Keyword);
        lead + 7 + (after.len() - after.trim_start().len())
    } else {
        lead
    };
    let Some(delim_pos) = find_kv_delimiter(line, key_start, spec.key_before_colon) else {
        return;
    };
    let key_end = line[key_start..delim_pos].trim_end().len() + key_start;
    push(out, base + key_start, base + key_end, SyntaxKind::Key);
    push(
        out,
        base + delim_pos,
        base + delim_pos + 1,
        SyntaxKind::Operator,
    );
    scan_kv_value(spec, line, delim_pos + 1, base, out);
}

fn find_kv_delimiter(line: &str, start: usize, allow_colon: bool) -> Option<usize> {
    let bytes = line.as_bytes();
    for (rel, &b) in bytes[start..].iter().enumerate() {
        if b == b'=' || (allow_colon && b == b':') {
            return Some(start + rel);
        }
    }
    None
}

fn scan_kv_value(
    spec: &LanguageSpec,
    line: &str,
    val_start: usize,
    base: usize,
    out: &mut Vec<SyntaxSpan>,
) {
    let bytes = line.as_bytes();
    let mut i = val_start;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return;
    }
    if is_leading_kv_comment(spec, bytes, val_start, i) {
        push(out, base + i, base + bytes.len(), SyntaxKind::Comment);
        return;
    }
    if is_quote(bytes[i], spec) {
        let end = scan_quoted(bytes, i, bytes[i]);
        push(out, base + i, base + end, SyntaxKind::String);
        scan_trailing_hash_comment(line, end, base, out);
        return;
    }
    let comment_at = find_whitespace_hash(bytes, i);
    let value_end = comment_at.unwrap_or(bytes.len());
    let raw_val = line[i..value_end].trim_end();
    let trimmed_end = i + raw_val.len();
    if is_standalone_number(raw_val) {
        push(out, base + i, base + trimmed_end, SyntaxKind::Number);
    } else if matches_keyword(raw_val, spec.keywords, false) {
        push(out, base + i, base + trimmed_end, SyntaxKind::Keyword);
    }
    if let Some(hash) = comment_at {
        push(out, base + hash, base + bytes.len(), SyntaxKind::Comment);
    }
}

fn is_leading_kv_comment(spec: &LanguageSpec, bytes: &[u8], val_start: usize, i: usize) -> bool {
    let first = bytes[i];
    let is_marker =
        first == b'#' || (spec.comments == CommentStyle::SemicolonOrHash && first == b';');
    i > val_start && is_marker && !is_hex_color(&bytes[i..])
}

fn scan_trailing_hash_comment(line: &str, from: usize, base: usize, out: &mut Vec<SyntaxSpan>) {
    let bytes = line.as_bytes();
    let mut i = from;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'#' {
        push(out, base + i, base + bytes.len(), SyntaxKind::Comment);
    }
}

fn find_whitespace_hash(bytes: &[u8], from: usize) -> Option<usize> {
    (from..bytes.len())
        .find(|&i| bytes[i] == b'#' && i > from && bytes[i - 1].is_ascii_whitespace())
}

fn is_hex_color(slice: &[u8]) -> bool {
    if slice.first() != Some(&b'#') {
        return false;
    }
    let hex_len = slice[1..]
        .iter()
        .take_while(|b| b.is_ascii_hexdigit())
        .count();
    matches!(hex_len, 3 | 4 | 6 | 8)
        && slice
            .get(1 + hex_len)
            .is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b';' | b','))
}

fn scan_log(text: &str, out: &mut Vec<SyntaxSpan>) {
    let mut offset = 0usize;
    for line in text.split('\n') {
        scan_log_line(line, offset, out);
        offset += line.len() + 1;
    }
}

fn scan_log_line(line: &str, base: usize, out: &mut Vec<SyntaxSpan>) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        i = scan_log_token(line, bytes, i, base, out);
    }
}

fn scan_log_token(
    line: &str,
    bytes: &[u8],
    i: usize,
    base: usize,
    out: &mut Vec<SyntaxSpan>,
) -> usize {
    if bytes[i] == b'"' || bytes[i] == b'\'' {
        let end = scan_quoted(bytes, i, bytes[i]);
        push(out, base + i, base + end, SyntaxKind::String);
        return end;
    }
    if let Some(ts_end) = match_iso_timestamp(bytes, i) {
        push(out, base + i, base + ts_end, SyntaxKind::Comment);
        return ts_end;
    }
    if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
        return scan_log_word(line, bytes, i, base, out);
    }
    if bytes[i].is_ascii_digit() && (i == 0 || !is_ident_byte(bytes[i - 1])) {
        if let Some(end) = scan_number_at(bytes, i) {
            push(out, base + i, base + end, SyntaxKind::Number);
            return end;
        }
    }
    i + 1
}

fn scan_log_word(
    line: &str,
    bytes: &[u8],
    start: usize,
    base: usize,
    out: &mut Vec<SyntaxSpan>,
) -> usize {
    let mut i = start;
    while i < bytes.len() && (is_ident_byte(bytes[i]) || bytes[i] == b'.') {
        i += 1;
    }
    let word = &line[start..i];
    if i < bytes.len() && bytes[i] == b'=' {
        push(out, base + start, base + i, SyntaxKind::Key);
        push(out, base + i, base + i + 1, SyntaxKind::Operator);
        return i + 1;
    }
    if let Some(kind) = log_level_kind(word) {
        push(out, base + start, base + i, kind);
    }
    i
}

fn match_iso_timestamp(bytes: &[u8], i: usize) -> Option<usize> {
    if i + 19 > bytes.len() || (i > 0 && is_ident_byte(bytes[i - 1])) {
        return None;
    }
    const TEMPLATE: &[u8; 19] = b"dddd-dd-ddTdd:dd:dd";
    let matches_template = bytes[i..i + 19]
        .iter()
        .zip(TEMPLATE.iter())
        .all(|(&actual, &pat)| match pat {
            b'd' => actual.is_ascii_digit(),
            b'T' => matches!(actual, b'T' | b' '),
            other => actual == other,
        });
    if !matches_template {
        return None;
    }
    let mut end = i + 19;
    if end < bytes.len() && bytes[end] == b'.' {
        let frac_start = end + 1;
        let mut frac = frac_start;
        while frac < bytes.len() && bytes[frac].is_ascii_digit() {
            frac += 1;
        }
        if frac > frac_start {
            end = frac;
        }
    }
    end = consume_iso_tz(bytes, end);
    Some(end)
}

fn consume_iso_tz(bytes: &[u8], i: usize) -> usize {
    if i >= bytes.len() {
        return i;
    }
    if bytes[i] == b'Z' {
        return i + 1;
    }
    if matches!(bytes[i], b'+' | b'-') && i + 5 <= bytes.len() {
        let tz = &bytes[i + 1..];
        if tz.len() >= 5
            && tz[0].is_ascii_digit()
            && tz[1].is_ascii_digit()
            && tz[2] == b':'
            && tz[3].is_ascii_digit()
            && tz[4].is_ascii_digit()
        {
            return i + 6;
        }
        if tz[0..4].iter().all(u8::is_ascii_digit) {
            return i + 5;
        }
    }
    i
}

fn log_level_kind(word: &str) -> Option<SyntaxKind> {
    match word {
        "ERROR" | "FATAL" | "CRIT" | "CRITICAL" | "PANIC" | "ERR" => Some(SyntaxKind::Operator),
        "WARN" | "WARNING" => Some(SyntaxKind::Type),
        "INFO" | "NOTICE" => Some(SyntaxKind::Keyword),
        "DEBUG" | "TRACE" => Some(SyntaxKind::Comment),
        _ => None,
    }
}

fn scan_markup(text: &str, out: &mut Vec<SyntaxSpan>) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            let end = find_subslice(bytes, i + 4, b"-->")
                .map(|p| p + 3)
                .unwrap_or(bytes.len());
            push(out, i, end, SyntaxKind::Comment);
            i = end;
            continue;
        }
        if bytes[i] == b'<' {
            i = scan_markup_tag(bytes, i, out);
            continue;
        }
        i += 1;
    }
}

fn scan_markup_tag(bytes: &[u8], start: usize, out: &mut Vec<SyntaxSpan>) -> usize {
    let mut i = start + 1;
    while i < bytes.len() && matches!(bytes[i], b'/' | b'?' | b'!') {
        i += 1;
    }
    let name_start = i;
    while i < bytes.len() && is_tag_byte(bytes[i]) {
        i += 1;
    }
    push(out, name_start, i, SyntaxKind::Type);
    while i < bytes.len() && bytes[i] != b'>' {
        i = scan_markup_attr_token(bytes, i, out);
    }
    if i < bytes.len() {
        i + 1
    } else {
        i
    }
}

fn scan_markup_attr_token(bytes: &[u8], i: usize, out: &mut Vec<SyntaxSpan>) -> usize {
    if bytes[i] == b'"' || bytes[i] == b'\'' {
        let end = scan_quoted(bytes, i, bytes[i]);
        push(out, i, end, SyntaxKind::String);
        return end;
    }
    if !is_tag_byte(bytes[i]) {
        return i + 1;
    }
    let mut end = i;
    while end < bytes.len() && is_tag_byte(bytes[end]) {
        end += 1;
    }
    push(out, i, end, SyntaxKind::Key);
    if end < bytes.len() && bytes[end] == b'=' {
        push(out, end, end + 1, SyntaxKind::Operator);
        return end + 1;
    }
    end
}

fn scan_code(spec: &LanguageSpec, text: &str, out: &mut Vec<SyntaxSpan>) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        i = scan_code_token(spec, text, bytes, i, out);
    }
}

fn scan_code_token(
    spec: &LanguageSpec,
    text: &str,
    bytes: &[u8],
    i: usize,
    out: &mut Vec<SyntaxSpan>,
) -> usize {
    if let Some(end) = try_comment(spec.comments, bytes, i) {
        push(out, i, end, SyntaxKind::Comment);
        return end;
    }
    if is_quote(bytes[i], spec) {
        let end = scan_quoted(bytes, i, bytes[i]);
        let kind = if spec.key_before_colon && next_non_ws_is(bytes, end, b':') {
            SyntaxKind::Key
        } else {
            SyntaxKind::String
        };
        push(out, i, end, kind);
        return end;
    }
    if bytes[i].is_ascii_digit() && (i == 0 || !is_ident_byte(bytes[i - 1])) {
        if let Some(end) = scan_number_at(bytes, i) {
            push(out, i, end, SyntaxKind::Number);
            return end;
        }
    }
    if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
        return scan_ident_token(spec, text, bytes, i, out);
    }
    if is_code_operator(spec, bytes[i]) {
        push(out, i, i + 1, SyntaxKind::Operator);
    }
    i + 1
}

fn is_code_operator(spec: &LanguageSpec, b: u8) -> bool {
    (spec.key_before_colon && b == b':') || (spec.key_before_equals && b == b'=')
}

fn scan_ident_token(
    spec: &LanguageSpec,
    text: &str,
    bytes: &[u8],
    start: usize,
    out: &mut Vec<SyntaxSpan>,
) -> usize {
    let mut end = start + 1;
    while end < bytes.len()
        && (is_ident_byte(bytes[end]) || (spec.key_before_colon && bytes[end] == b'-'))
    {
        end += 1;
    }
    let word = &text[start..end];
    if (spec.key_before_colon && next_non_ws_is(bytes, end, b':'))
        || (spec.key_before_equals && next_non_ws_is(bytes, end, b'='))
    {
        push(out, start, end, SyntaxKind::Key);
    } else if matches_keyword(word, spec.keywords, spec.case_insensitive_kw) {
        push(out, start, end, SyntaxKind::Keyword);
    } else if matches_keyword(word, spec.types, false) {
        push(out, start, end, SyntaxKind::Type);
    }
    end
}

fn try_comment(style: CommentStyle, bytes: &[u8], i: usize) -> Option<usize> {
    match style {
        CommentStyle::None | CommentStyle::HtmlBlock => None,
        CommentStyle::SlashSlash => bytes[i..].starts_with(b"//").then(|| line_end(bytes, i)),
        CommentStyle::SlashBoth => try_slash_both_comment(bytes, i, false),
        CommentStyle::CssSlashBoth => try_slash_both_comment(bytes, i, true),
        CommentStyle::Hash => (bytes[i] == b'#').then(|| line_end(bytes, i)),
        CommentStyle::HashStrict => try_strict_comment(bytes, i, false),
        CommentStyle::SemicolonOrHash => try_strict_comment(bytes, i, true),
        CommentStyle::DoubleDash => bytes[i..].starts_with(b"--").then(|| line_end(bytes, i)),
        CommentStyle::BatchRem => try_batch_comment(bytes, i),
    }
}

fn try_slash_both_comment(bytes: &[u8], i: usize, css_urls: bool) -> Option<usize> {
    let is_url = css_urls && i > 0 && (bytes[i - 1] == b':' || is_css_url_prefix(bytes, i));
    if bytes[i..].starts_with(b"//") && !is_url {
        Some(line_end(bytes, i))
    } else {
        block_comment_end(bytes, i)
    }
}

fn is_css_url_prefix(bytes: &[u8], i: usize) -> bool {
    let mut j = i;
    while j > 0 && matches!(bytes[j - 1], b' ' | b'\t' | b'\n' | b'\r' | 0x0C) {
        j -= 1;
    }
    j >= 4
        && bytes[j - 4..j].eq_ignore_ascii_case(b"url(")
        && (j == 4 || !is_ident_byte(bytes[j - 5]))
}

fn try_strict_comment(bytes: &[u8], i: usize, allow_semicolon: bool) -> Option<usize> {
    let at_boundary = i == 0 || bytes[i - 1] == b'\n' || bytes[i - 1].is_ascii_whitespace();
    let is_marker = bytes[i] == b'#' || (allow_semicolon && bytes[i] == b';');
    (at_boundary && is_marker).then(|| line_end(bytes, i))
}

fn try_batch_comment(bytes: &[u8], i: usize) -> Option<usize> {
    let is_line_start = i == 0 || bytes[i - 1] == b'\n';
    (is_line_start && (bytes[i..].starts_with(b"::") || starts_with_rem(&bytes[i..])))
        .then(|| line_end(bytes, i))
}

fn starts_with_rem(slice: &[u8]) -> bool {
    let mut i = 0;
    while i < slice.len() && matches!(slice[i], b' ' | b'\t') {
        i += 1;
    }
    let rest = &slice[i..];
    rest.len() >= 3
        && rest[..3].eq_ignore_ascii_case(b"rem")
        && rest.get(3).is_none_or(|&b| b.is_ascii_whitespace())
}

fn block_comment_end(bytes: &[u8], i: usize) -> Option<usize> {
    if !bytes[i..].starts_with(b"/*") {
        return None;
    }
    Some(
        find_subslice(bytes, i + 2, b"*/")
            .map(|p| p + 2)
            .unwrap_or(bytes.len()),
    )
}

fn find_subslice(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from + needle.len() > haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|rel| from + rel)
}

fn line_end(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .position(|&b| b == b'\n')
        .map(|p| from + p)
        .unwrap_or(bytes.len())
}

fn is_quote(b: u8, spec: &LanguageSpec) -> bool {
    b == b'"' || (spec.single_quote && b == b'\'') || (spec.backtick && b == b'`')
}

fn scan_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            return i + 1;
        }
        if bytes[i] == b'\n' {
            return i;
        }
        i += 1;
    }
    i
}

fn scan_number_at(bytes: &[u8], start: usize) -> Option<usize> {
    let mut end = start + 1;
    while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
        end += 1;
    }
    if end < bytes.len() && is_ident_byte(bytes[end]) {
        return None;
    }
    Some(end)
}

fn is_standalone_number(raw: &str) -> bool {
    let s = raw.strip_prefix('-').unwrap_or(raw);
    !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && s.bytes().any(|b| b.is_ascii_digit())
        && s.bytes().filter(|&b| b == b'.').count() <= 1
}

fn next_non_ws_is(bytes: &[u8], from: usize, target: u8) -> bool {
    for &b in &bytes[from..] {
        if b == b'\n' {
            return false;
        }
        if !b.is_ascii_whitespace() {
            return b == target;
        }
    }
    false
}

fn matches_keyword(word: &str, list: &[&str], case_insensitive: bool) -> bool {
    if case_insensitive {
        list.iter().any(|kw| kw.eq_ignore_ascii_case(word))
    } else {
        list.contains(&word)
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_tag_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':')
}
