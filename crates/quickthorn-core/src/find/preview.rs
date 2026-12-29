//! Bounded text context for one find hit — `Query::FindPreview`, the Find
//! dialog's F3 preview (workspace-find-redesign 7.6).
//!
//! The file is opened through the viewer's own session
//! ([`ViewerSession::open`]: mode detection, BOM) and read once, at most
//! [`FIND_PREVIEW_SCAN_MAX_BYTES`] past the BOM
//! ([`ViewerSession::read_text_prefix`]). The first line the search's content
//! criterion matches — with the walk's own compiled matcher, so its case,
//! whole-word and regex rules — is located inside those bytes, and a few
//! lines around it are returned. Nothing is listed and nothing is kept: a
//! preview is read when asked and forgotten once answered.

use std::sync::Arc;

use quickthorn_api::{
    ApiError, FindPreview, FindPreviewContent, FindPreviewLine, FindPreviewSpan,
    FindPreviewUnsupported, FIND_PREVIEW_CONTEXT_LINES, FIND_PREVIEW_LEADING_LINES,
    FIND_PREVIEW_LINE_MAX_BYTES, FIND_PREVIEW_LINE_SPANS_MAX, FIND_PREVIEW_SCAN_MAX_BYTES,
};
use quickthorn_vfs::{VPath, VfsProvider};

use crate::error::Result;
use crate::viewer::{ResolvedMode, ViewerOpenOptions, ViewerSession};

use super::content::{ContentMatcher, BINARY_PROBE};
use super::engine::FindHit;

/// What a find session keeps to preview its hits: the provider it walked
/// and its compiled content matcher.
pub(crate) struct PreviewSource {
    pub(crate) provider: Arc<dyn VfsProvider + Send + Sync>,
    /// The search's content matcher when it had a positive content criterion
    /// (`contains` / `regex`); `None` for name-only and `not_contains`.
    pub(crate) matcher: Option<Arc<ContentMatcher>>,
}

/// Preview hit `id` (`hit`) of session `session`.
pub(crate) fn preview_hit(
    source: &PreviewSource,
    session: u64,
    id: u64,
    hit: &FindHit,
) -> FindPreview {
    let answer = |changed: bool, content: FindPreviewContent| FindPreview {
        session,
        hit: id,
        path: hit.path.display(),
        changed,
        content,
    };
    let unsupported = |reason| FindPreviewContent::Unsupported { reason };
    let unreadable = |err: crate::error::CoreError| FindPreviewContent::Unreadable {
        failure: ApiError::from(err),
    };
    if hit.is_dir {
        return answer(false, unsupported(FindPreviewUnsupported::Folder));
    }
    let meta = match source.provider.metadata(&hit.path) {
        Ok(meta) => meta,
        Err(err) => return answer(false, unreadable(err.into())),
    };
    let changed = meta.size != hit.size || meta.mtime != hit.mtime;
    if meta.is_dir() {
        return answer(changed, unsupported(FindPreviewUnsupported::Folder));
    }
    match text_context(source, &hit.path) {
        Ok(content) => answer(changed, content),
        Err(err) => answer(changed, unreadable(err)),
    }
}

fn text_context(source: &PreviewSource, path: &VPath) -> Result<FindPreviewContent> {
    let viewer = ViewerSession::open(
        Arc::clone(&source.provider),
        path.clone(),
        ViewerOpenOptions::default(),
    )?;
    let reason = match viewer.mode() {
        ResolvedMode::Image => Some(FindPreviewUnsupported::Image),
        ResolvedMode::Hex => Some(FindPreviewUnsupported::Binary),
        ResolvedMode::Text if viewer.document_kind().is_some() => {
            Some(FindPreviewUnsupported::Document)
        }
        ResolvedMode::Text => None,
    };
    if let Some(reason) = reason {
        return Ok(FindPreviewContent::Unsupported { reason });
    }
    let bytes = viewer.read_text_prefix(FIND_PREVIEW_SCAN_MAX_BYTES)?;
    // Find's own binary rule: a NUL where its probe looks is never text.
    if bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
        return Ok(FindPreviewContent::Unsupported {
            reason: FindPreviewUnsupported::Binary,
        });
    }
    let text_start = viewer.content_start();
    let scan_complete = (bytes.len() as u64) < FIND_PREVIEW_SCAN_MAX_BYTES
        || viewer.file_size().saturating_sub(text_start) <= FIND_PREVIEW_SCAN_MAX_BYTES;

    let lines = split_lines(&bytes, scan_complete);
    let matcher = source.matcher.as_deref();
    let match_line = matcher.and_then(|matcher| {
        lines
            .iter()
            .position(|line| matcher.match_line(&bytes[line.start..line.end], 0).0)
    });
    let context = FIND_PREVIEW_CONTEXT_LINES as usize;
    let (first, end) = match match_line {
        Some(at) => (
            at.saturating_sub(context),
            (at + context + 1).min(lines.len()),
        ),
        None => (0, (FIND_PREVIEW_LEADING_LINES as usize).min(lines.len())),
    };
    let shown = lines[first..end]
        .iter()
        .enumerate()
        .map(|(offset, line)| {
            let raw = &bytes[line.start..line.end];
            let spans = matcher.map_or_else(Vec::new, |matcher| {
                matcher
                    .match_line(raw, FIND_PREVIEW_LINE_SPANS_MAX as usize)
                    .1
            });
            clip_line(
                (first + offset) as u64,
                text_start + line.start as u64,
                raw,
                &spans,
                line.partial,
            )
        })
        .collect();
    Ok(FindPreviewContent::Text {
        lines: shown,
        match_line: match_line.map(|at| at as u64),
        content_searched: matcher.is_some(),
        scanned_bytes: bytes.len() as u64,
        scan_complete,
    })
}

/// One line of the scanned bytes: `bytes[start..end]` without its line
/// break (nor a `\r` before it).
struct LineRange {
    start: usize,
    end: usize,
    /// The scan bound cut the line: more of it follows in the file.
    partial: bool,
}

fn split_lines(bytes: &[u8], scan_complete: bool) -> Vec<LineRange> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    while start < bytes.len() {
        let (end, next, partial) = match bytes[start..].iter().position(|&b| b == b'\n') {
            Some(at) => (start + at, start + at + 1, false),
            None => (bytes.len(), bytes.len(), !scan_complete),
        };
        let trimmed = if end > start && bytes[end - 1] == b'\r' && !partial {
            end - 1
        } else {
            end
        };
        lines.push(LineRange {
            start,
            end: trimmed,
            partial,
        });
        start = next;
    }
    lines
}

/// A line as shown: at most [`FIND_PREVIEW_LINE_MAX_BYTES`], clipped around
/// its first match (a quarter of the room before it) or from its start, on
/// UTF-8 character boundaries. Spans survive only on valid UTF-8 text, where
/// their byte offsets mean what they say.
fn clip_line(
    line: u64,
    byte_offset: u64,
    raw: &[u8],
    spans: &[(usize, usize)],
    partial: bool,
) -> FindPreviewLine {
    let room = FIND_PREVIEW_LINE_MAX_BYTES as usize;
    let (from, to) = if raw.len() <= room {
        (0, raw.len())
    } else {
        let anchor = spans.first().map_or(0, |span| span.0);
        let mut from = anchor.saturating_sub(room / 4).min(raw.len() - room);
        while from > 0 && is_continuation(raw[from]) {
            from -= 1;
        }
        let mut to = (from + room).min(raw.len());
        while to > from && to < raw.len() && is_continuation(raw[to]) {
            to -= 1;
        }
        (from, to)
    };
    let slice = &raw[from..to];
    let (text, matches) = match std::str::from_utf8(slice) {
        Ok(text) => (
            text.to_owned(),
            spans
                .iter()
                .filter(|span| span.0 >= from && span.1 <= to)
                .map(|span| FindPreviewSpan {
                    start: (span.0 - from) as u64,
                    end: (span.1 - from) as u64,
                })
                .collect(),
        ),
        Err(_) => (String::from_utf8_lossy(slice).into_owned(), Vec::new()),
    };
    FindPreviewLine {
        line,
        byte_offset: byte_offset + from as u64,
        text,
        clipped_start: from > 0,
        clipped_end: to < raw.len() || partial,
        matches,
    }
}

fn is_continuation(byte: u8) -> bool {
    byte & 0xC0 == 0x80
}
