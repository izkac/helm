//! Windowed text reads with a sparse line-offset index (re-open + skip).

use regex::bytes::Regex;

use crate::error::Result;
use crate::find::LiteralFinder;

use super::search::{SearchCriteria, SearchMatch, MAX_REGEX_LINE_BYTES};
use super::session::{DetectedEncoding, ViewerSession};
use super::syntax::SyntaxSpan;

/// Cap on bytes retained for a single displayed line (ultra-long / no-newline
/// files still use bounded buffers; the rest of the line is not materialised).
fn max_line_bytes(session: &ViewerSession) -> u64 {
    (session.chunk_size() as u64)
        .saturating_mul(4)
        .max(256 * 1024)
}

/// One decoded text line in a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextLine {
    /// Absolute line index in the file (0-based).
    pub line_index: u64,
    /// Absolute byte offset of the line start in the file.
    pub byte_offset: u64,
    /// Decoded line text (no trailing `\n` / `\r\n`).
    pub text: String,
}

/// One match within a returned line. Byte positions are local
/// to that line's decoded UTF-8 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchSpan {
    pub line_index: u64,
    pub byte_start: u64,
    pub byte_end: u64,
    pub active: bool,
}

/// Bounded text window result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextWindow {
    pub lines: Vec<TextLine>,
    /// Best-effort syntax spans over the concatenated window text (optional).
    pub spans: Vec<SyntaxSpan>,
    /// Match spans only for lines in this window.
    pub match_spans: Vec<MatchSpan>,
    /// True when no further lines exist past this window.
    pub exhausted: bool,
    /// Lines the session has indexed so far (>= the lines any window has
    /// returned). Grows as reads extend the sparse index; once
    /// [`Self::exhausted`] is true this is the file's exact line count. A
    /// scroll surface sizes itself over this prefix and grows honestly.
    pub indexed_lines: u64,
}

/// Real (renderable) lines in the index. A file ending in `\n` leaves one
/// phantom start at EOF — the would-be line after the final newline. It is
/// never materialized by a window read, so counting it made `exhausted`
/// unreachable for the last real window (one extra empty page) and would
/// oversize a scroll surface by a line. Only a COMPLETE index can carry the
/// phantom: mid-scan, the last entry is a real line still being read.
pub(super) fn indexed_real_lines(session: &ViewerSession) -> u64 {
    let len = session.line_index().len() as u64;
    if len > 0 {
        if let Some(&last) = session.line_index().last() {
            // An entry AT the content end is always the phantom: zero bytes
            // remain, so no real line can start there. This must not require
            // a complete index — `ensure_line_index` stops the moment it has
            // `need_lines` entries, so a newline-terminated N-line file
            // queried with len N+1 holds the phantom while still marked
            // incomplete, and counting it produced an off-by-one extent and
            // a phantom blank row exactly at the frontend's first window.
            if last >= session.file_size() {
                return len - 1;
            }
        }
    }
    len
}

pub(super) fn query_window(
    session: &mut ViewerSession,
    offset: u64,
    len: u32,
    regex_search: Option<(&Regex, Option<&SearchMatch>)>,
) -> Result<TextWindow> {
    if len == 0 {
        let indexed_lines = indexed_real_lines(session);
        return Ok(TextWindow {
            lines: Vec::new(),
            spans: Vec::new(),
            match_spans: Vec::new(),
            exhausted: false,
            indexed_lines,
        });
    }

    // One entry BEYOND the window: when a query ends exactly at the last
    // real line, that extra entry is the phantom at content end, which is
    // what proves completeness — without it a fresh session answering
    // `len == line count` reported `exhausted: false` (re-review R2).
    ensure_line_index(
        session,
        offset.saturating_add(u64::from(len)).saturating_add(1),
    )?;

    let index_len = session.line_index().len();
    if offset as usize >= index_len {
        return Ok(TextWindow {
            lines: Vec::new(),
            spans: Vec::new(),
            match_spans: Vec::new(),
            exhausted: session.line_index_complete(),
            indexed_lines: indexed_real_lines(session),
        });
    }

    let start_byte = session.line_index()[offset as usize];
    let end_line = (offset as usize)
        .saturating_add(len as usize)
        .min(index_len);
    // Prefer the next indexed line start; otherwise cap so a multi-GB
    // newline-free file never materialises into memory.
    let read_end = if end_line < index_len {
        session.line_index()[end_line]
    } else {
        start_byte
            .saturating_add(max_line_bytes(session).saturating_mul(u64::from(len).max(1)))
            .min(session.file_size())
    };

    let mut handle = session.open_handle()?;
    session.skip_bytes(&mut handle, start_byte)?;
    let need = read_end.saturating_sub(start_byte);
    let bytes = read_exact_bounded(session, &mut handle, need)?;

    let mut lines = Vec::new();
    let mut match_spans = Vec::new();
    let mut cursor = 0usize;
    let mut line_no = offset;
    let mut lossy = matches!(session.encoding(), Some(DetectedEncoding::Utf8Lossy));

    while lines.len() < len as usize {
        if cursor >= bytes.len() {
            break;
        }
        let rel = bytes[cursor..]
            .iter()
            .position(|&b| b == b'\n')
            .map(|p| cursor + p);
        let (line_bytes, next) = match rel {
            Some(nl) => {
                let end = if nl > cursor && bytes[nl - 1] == b'\r' {
                    nl - 1
                } else {
                    nl
                };
                (&bytes[cursor..end], nl + 1)
            }
            None => (&bytes[cursor..], bytes.len()),
        };

        let (text, was_lossy) = decode_line(line_bytes);
        if was_lossy {
            lossy = true;
        }
        let line = TextLine {
            line_index: line_no,
            byte_offset: start_byte + cursor as u64,
            text,
        };
        if let Some((regex, active)) = regex_search {
            if (rel.is_some() || start_byte + next as u64 >= session.file_size())
                && line_bytes.len() <= MAX_REGEX_LINE_BYTES
            {
                append_regex_spans(
                    &mut match_spans,
                    regex,
                    &line,
                    line_bytes,
                    was_lossy,
                    active,
                );
            }
        }
        lines.push(line);
        line_no += 1;
        cursor = next;
        if rel.is_none() {
            break;
        }
    }

    if lossy {
        session.set_encoding(DetectedEncoding::Utf8Lossy);
    }

    let indexed_lines = indexed_real_lines(session);
    let exhausted =
        session.line_index_complete() && offset.saturating_add(lines.len() as u64) >= indexed_lines;

    Ok(TextWindow {
        lines,
        spans: Vec::new(),
        match_spans,
        exhausted,
        indexed_lines,
    })
}

fn append_regex_spans(
    spans: &mut Vec<MatchSpan>,
    regex: &Regex,
    line: &TextLine,
    raw: &[u8],
    lossy: bool,
    active: Option<&SearchMatch>,
) {
    const MAX_WINDOW_SPANS: usize = 4096;
    let make_span = |start, end| {
        let offset = |byte| {
            if lossy {
                String::from_utf8_lossy(&raw[..byte]).len()
            } else {
                byte
            }
        };
        let byte_start = offset(start);
        let byte_end = offset(end);
        line.text
            .get(byte_start..byte_end)
            .filter(|text| !text.is_empty())?;
        Some(MatchSpan {
            line_index: line.line_index,
            byte_start: byte_start as u64,
            byte_end: byte_end as u64,
            active: active.is_some_and(|matched| {
                matched.byte_start == line.byte_offset + start as u64
                    && matched.byte_end == line.byte_offset + end as u64
            }),
        })
    };
    let first = spans.len();
    spans.extend(
        regex
            .find_iter(raw)
            .filter(|found| !found.is_empty())
            .take(MAX_WINDOW_SPANS.saturating_sub(first))
            .filter_map(|found| make_span(found.start(), found.end())),
    );
    if let Some(matched) = active.filter(|matched| matched.line == line.line_index) {
        let start = matched.byte_start.saturating_sub(line.byte_offset);
        let end = matched.byte_end.saturating_sub(line.byte_offset);
        if end <= raw.len() as u64 && !spans[first..].iter().any(|span| span.active) {
            if let Some(span) = make_span(start as usize, end as usize).filter(|span| span.active) {
                spans.push(span);
            }
        }
    }
}

fn decode_line(bytes: &[u8]) -> (String, bool) {
    match std::str::from_utf8(bytes) {
        Ok(s) => (s.to_owned(), false),
        Err(_) => (String::from_utf8_lossy(bytes).into_owned(), true),
    }
}

fn read_exact_bounded(
    session: &ViewerSession,
    handle: &mut quickthorn_vfs::ReadHandle,
    need: u64,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut remaining = need;
    let mut buf = vec![0u8; session.chunk_size()];
    while remaining > 0 {
        let want = (buf.len() as u64).min(remaining) as usize;
        let n = handle.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        remaining -= n as u64;
    }
    Ok(out)
}

/// Extend the sparse line index until it covers `need_lines` starts (or EOF).
///
/// Stops early once enough line starts are known — never required to drain a
/// multi-GB newline-free file just to answer a short window at the start.
pub(super) fn ensure_line_index(session: &mut ViewerSession, need_lines: u64) -> Result<()> {
    if session.line_index().is_empty() {
        let start = session.content_start();
        session.line_index_mut().push(start);
    }
    if session
        .line_index()
        .last()
        .is_some_and(|&start| start >= session.file_size())
    {
        // The last entry sits at the content end — nothing remains to scan,
        // so the index is complete even if no read ever returned 0 bytes.
        session.set_line_index_complete(true);
    }
    if session.line_index_complete() || session.line_index().len() as u64 >= need_lines {
        return Ok(());
    }

    let start_from = *session
        .line_index()
        .last()
        .unwrap_or(&session.content_start());

    let mut handle = session.open_handle()?;
    session.skip_bytes(&mut handle, start_from)?;

    let mut buf = vec![0u8; session.chunk_size()];
    let mut abs = start_from;

    loop {
        if session
            .line_index()
            .last()
            .is_some_and(|&start| start >= session.file_size())
        {
            session.set_line_index_complete(true);
            return Ok(());
        }
        if session.line_index().len() as u64 >= need_lines {
            return Ok(());
        }
        let n = handle.read(&mut buf)?;
        if n == 0 {
            session.set_line_index_complete(true);
            return Ok(());
        }
        for (i, &b) in buf[..n].iter().enumerate() {
            if b == b'\n' {
                let next_start = abs + i as u64 + 1;
                if next_start <= session.file_size()
                    && session.line_index().last().copied() != Some(next_start)
                {
                    session.line_index_mut().push(next_start);
                }
                if session.line_index().len() as u64 >= need_lines {
                    // The entry just pushed may be the phantom at content
                    // end — that proves exhaustion even on this early exit.
                    if session
                        .line_index()
                        .last()
                        .is_some_and(|&start| start >= session.file_size())
                    {
                        session.set_line_index_complete(true);
                    }
                    return Ok(());
                }
            }
        }
        abs += n as u64;
        if abs >= session.file_size() {
            session.set_line_index_complete(true);
            return Ok(());
        }
    }
}

pub(super) fn match_spans_for_window(
    lines: &[TextLine],
    criteria: &SearchCriteria,
    active_match: Option<&SearchMatch>,
) -> Vec<MatchSpan> {
    let needle = criteria.needle.as_bytes();
    let finder = LiteralFinder::new(needle, criteria.match_case);
    let mut spans = Vec::new();
    for line in lines {
        let bytes = line.text.as_bytes();
        let mut from = 0usize;
        while let Some(position) = finder.find_at(bytes, from) {
            let absolute_start = line.byte_offset.saturating_add(position as u64);
            let absolute_end = absolute_start.saturating_add(needle.len() as u64);
            spans.push(MatchSpan {
                line_index: line.line_index,
                byte_start: position as u64,
                byte_end: position.saturating_add(needle.len()) as u64,
                active: active_match.is_some_and(|active| {
                    active.byte_start == absolute_start && active.byte_end == absolute_end
                }),
            });
            from = position.saturating_add(1);
        }
    }
    spans
}
