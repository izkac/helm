//! Chunked content scan for find (overlapping reads, never `read_to_end`).

use std::fmt::Write as _;

use quickthorn_vfs::ReadHandle;
use regex::bytes::{Regex, RegexBuilder};

use crate::error::Result;

/// How a content needle matches (find power-search filters).
///
/// Default (both flags false) reproduces the original raw byte search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ContentMatchOptions {
    /// Byte-exact comparison when true; ASCII-case-insensitive otherwise
    /// (folding is ASCII-only — multi-byte case folding is out of scope for
    /// a byte-level scan).
    pub(crate) case_sensitive: bool,
    /// Bytes immediately before/after a match must not be ASCII alphanumeric
    /// or `_`; stream boundaries count as word boundaries.
    pub(crate) whole_words: bool,
}

/// A find content needle, compiled once per walk and reused for every file.
pub(crate) struct ContentMatcher {
    kind: ContentKind,
}

enum ContentKind {
    /// `contains`: a literal byte needle.
    Literal {
        finder: LiteralFinder,
        whole_words: bool,
    },
    /// `regex`: matched line by line (see [`ContentMatcher::regex`]).
    Regex(Regex),
}

/// Longest line (bytes, without its `\n`) a content regex is matched
/// against at once. A longer line is matched in consecutive pieces of this
/// size, each treated as a line of its own — a match that would cross a
/// piece edge is not found (the documented match-span limit).
pub(crate) const REGEX_LINE_MAX_BYTES: usize = 1024 * 1024;

impl ContentMatcher {
    pub(crate) fn new(needle: &str, options: ContentMatchOptions) -> Self {
        Self {
            kind: ContentKind::Literal {
                finder: LiteralFinder::new(needle.as_bytes(), options.case_sensitive),
                whole_words: options.whole_words,
            },
        }
    }

    /// Compile a content regular expression (the `regex` crate's syntax).
    ///
    /// Semantics: the file is matched line by line — a line ends at `\n`
    /// (a `\r` right before it is not part of the line), so a match never
    /// spans a line break and `^` / `$` anchor at each line; lines longer
    /// than [`REGEX_LINE_MAX_BYTES`] are matched in pieces of that size.
    /// Case-insensitive matching uses the regex crate's Unicode simple case
    /// folding (unlike `contains`, which folds ASCII only). Whole word wraps
    /// the expression in ASCII word boundaries — `(?-u:\b)(?:…)(?-u:\b)` —
    /// so the match starts and ends between an ASCII word byte
    /// (`[A-Za-z0-9_]`) and a non-word byte or the line edge. Binary files
    /// are skipped exactly as for `contains`.
    ///
    /// A pattern that does not compile is a typed field error on `content`.
    pub(crate) fn regex(pattern: &str, options: ContentMatchOptions) -> crate::error::Result<Self> {
        let compile = |source: &str| {
            RegexBuilder::new(source)
                .case_insensitive(!options.case_sensitive)
                .build()
                .map_err(|err| crate::error::CoreError::InvalidFindCriteria {
                    field: "content".to_owned(),
                    problem: quickthorn_api::FindCriteriaProblem::InvalidRegex,
                    reason: err.to_string(),
                })
        };
        // Compiled as given first, so a pattern that only parses once
        // wrapped (`a)(b`) is still refused.
        let plain = compile(pattern)?;
        let regex = if options.whole_words {
            compile(&format!(r"(?-u:\b)(?:{pattern})(?-u:\b)"))?
        } else {
            plain
        };
        Ok(Self {
            kind: ContentKind::Regex(regex),
        })
    }

    /// Whether one text line (no line break) matches, and where — at most
    /// `max` non-empty `(start, end)` byte spans, left to right. The line's
    /// edges count as word boundaries, as a line break does in the stream
    /// scan, so a line matches here exactly when [`content_scan`] would
    /// match it on its own (the result preview locates a hit's match with
    /// this; `REGEX_LINE_MAX_BYTES` pieces never apply to its bounded
    /// lines).
    pub(crate) fn match_line(&self, line: &[u8], max: usize) -> (bool, Vec<(usize, usize)>) {
        let mut spans = Vec::new();
        match &self.kind {
            ContentKind::Literal {
                finder,
                whole_words,
            } => {
                let len = finder.len();
                if len == 0 {
                    return (true, spans);
                }
                let mut matched = false;
                let mut from = 0usize;
                while let Some(pos) = finder.find_at(line, from) {
                    let whole = !*whole_words
                        || ((pos == 0 || !is_word_byte(line[pos - 1]))
                            && line.get(pos + len).is_none_or(|&b| !is_word_byte(b)));
                    if !whole {
                        from = pos + 1;
                        continue;
                    }
                    matched = true;
                    if spans.len() >= max {
                        break;
                    }
                    spans.push((pos, pos + len));
                    from = pos + len;
                }
                (matched, spans)
            }
            ContentKind::Regex(regex) => {
                let matched = regex.is_match(line);
                if matched {
                    spans.extend(
                        regex
                            .find_iter(line)
                            .filter(|found| found.end() > found.start())
                            .take(max)
                            .map(|found| (found.start(), found.end())),
                    );
                }
                (matched, spans)
            }
        }
    }
}

/// Leading stream bytes checked for a NUL byte to tell binary from text —
/// git's rule and size. A NUL there makes the file binary: never a content
/// hit, and reading stops at once instead of scanning object code or media
/// for a text needle.
pub(crate) const BINARY_PROBE: usize = 8 * 1024;

/// How reading one file for a content criterion ended — what the find walk
/// turns into a hit, a non-hit or a counted skip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ContentScan {
    /// The needle was found (and the binary probe passed).
    Matched(ContentMatch),
    /// Read to its end: valid UTF-8 text without a match.
    NotFound,
    /// Read to its end without a match, but not valid UTF-8.
    InvalidEncoding,
    /// A NUL byte in the first [`BINARY_PROBE`] bytes.
    Binary,
    /// Longer than the scan limit, with no match in that many leading bytes.
    OverLimit,
    /// The search was cancelled before the file was judged.
    Cancelled,
}

/// One-based line and scalar column in the content stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ContentPosition {
    pub(crate) line: u64,
    pub(crate) column: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentMatch {
    pub position: ContentPosition,
    pub excerpt: Option<Box<quickthorn_api::FindMatchExcerpt>>,
}

impl ContentPosition {
    // Use only bytes the matcher already holds. Bound the work even on a
    // multi-megabyte line, and never include the next or previous line.
    fn found(self, bytes: &[u8], start: usize, end: usize) -> ContentMatch {
        let left = &bytes[start.saturating_sub(48)..start];
        let before = left
            .rsplit(|&b| b == b'\n' || b == b'\r')
            .next()
            .unwrap_or_default();
        let right = &bytes[start..bytes.len().min(start + 144)];
        let line = right
            .split(|&b| b == b'\n' || b == b'\r')
            .next()
            .unwrap_or_default();
        // The left clip or retained overlap may start inside a scalar.
        let before = &before[before.iter().take_while(|&&b| b & 0xc0 == 0x80).count()..];
        // The buffer or right clip can end inside one, too. Keep the
        // lossy representation of genuinely invalid bytes in the file.
        let line = match std::str::from_utf8(line) {
            Err(error) if error.error_len().is_none() => &line[..error.valid_up_to()],
            _ => line,
        };
        let (matched, after) = line.split_at((end - start).min(line.len()));
        let excerpt = quickthorn_api::FindMatchExcerpt {
            before: String::from_utf8_lossy(before)
                .trim_start_matches('\u{feff}')
                .to_owned(),
            matched: String::from_utf8_lossy(matched).into_owned(),
            after: String::from_utf8_lossy(after).into_owned(),
        };
        ContentMatch {
            position: self.after(&bytes[..start]),
            excerpt: Some(Box::new(excerpt)),
        }
    }

    const START: Self = Self { line: 1, column: 1 };

    fn after(mut self, bytes: &[u8]) -> Self {
        let mut last_nl = None;
        for pos in memchr::memchr_iter(b'\n', bytes) {
            self.line += 1;
            last_nl = Some(pos);
        }
        let tail = match last_nl {
            Some(pos) => {
                self.column = 1;
                &bytes[pos + 1..]
            }
            None => bytes,
        };
        for &byte in tail {
            if byte & 0xC0 != 0x80 {
                // Count UTF-8 lead bytes, including ASCII. A continuation
                // byte can be the first byte of a retained chunk.
                self.column += 1;
            }
        }
        self
    }
}

/// Scan `handle` for the matcher's needle using reads of at most
/// `chunk_size` bytes, retaining an overlap so a match that straddles two
/// chunks is still found, and say how the scan ended ([`ContentScan`]).
///
/// Matching is a byte search for the needle (equivalent to a UTF-8
/// substring search on valid text, and safe across chunk boundaries that
/// bisect multi-byte codepoints), refined by [`ContentMatchOptions`]; a
/// found match counts whatever the file's encoding. Alongside, the whole
/// stream read so far is validated as UTF-8 (a sequence split across reads
/// is completed by the next one; one cut off at the end of the file is
/// invalid), so a scan that reaches the end without a match can say whether
/// it read valid text ([`ContentScan::NotFound`]) or not
/// ([`ContentScan::InvalidEncoding`]) — never lossy decoding.
///
/// A binary file (see [`BINARY_PROBE`]) never matches. At most `limit`
/// bytes are inspected: a longer file without a match in them is
/// [`ContentScan::OverLimit`]. An empty needle matches immediately (caller
/// should treat empty content pattern as "no content filter" before
/// calling).
///
/// `is_cancelled` is polled before each read, so a cancel mid-file stops
/// after the read in flight ([`ContentScan::Cancelled`]).
/// Minimal chunk-read source shared by VFS [`ReadHandle`]s and streaming
/// archive member readers (`&mut dyn std::io::Read`).
trait ChunkRead {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize>;
}

impl ChunkRead for ReadHandle {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        Ok(self.read(buf)?)
    }
}

struct IoReader<'a>(&'a mut dyn std::io::Read);

impl ChunkRead for IoReader<'_> {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.0.read(buf).map_err(|err| {
            crate::error::CoreError::Vfs(quickthorn_vfs::VfsError::Io {
                message: err.to_string(),
            })
        })
    }
}

struct FileReader<'a>(&'a mut std::fs::File);

impl ChunkRead for FileReader<'_> {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        std::io::Read::read(self.0, buf).map_err(|err| {
            crate::error::CoreError::Vfs(quickthorn_vfs::VfsError::Io {
                message: err.to_string(),
            })
        })
    }
}

pub(crate) fn content_scan(
    handle: &mut ReadHandle,
    matcher: &ContentMatcher,
    buf: &mut [u8],
    limit: u64,
    is_cancelled: impl FnMut() -> bool,
) -> Result<ContentScan> {
    scan_source(handle, matcher, buf, limit, false, is_cancelled)
}

/// Same streaming content scan as [`content_scan`], directly over an open
/// synchronous local disk [`std::fs::File`] without boxing a VFS `ReadSource`.
///
/// `short_read_is_eof` is enabled because synchronous `ReadFile` on a verified
/// `FILE_TYPE_DISK` handle only returns fewer bytes than requested at EOF,
/// saving a redundant second `ReadFile` syscall on every file smaller than
/// `buf.len()`.
pub(crate) fn content_scan_file(
    file: &mut std::fs::File,
    matcher: &ContentMatcher,
    buf: &mut [u8],
    limit: u64,
    is_cancelled: impl FnMut() -> bool,
) -> Result<ContentScan> {
    let mut source = FileReader(file);
    scan_source(&mut source, matcher, buf, limit, true, is_cancelled)
}

/// Same streaming content scan as [`content_scan`], over a borrowed
/// `std::io::Read` (such as a bounded streaming archive member).
pub(crate) fn content_scan_reader(
    reader: &mut dyn std::io::Read,
    matcher: &ContentMatcher,
    chunk_size: usize,
    limit: u64,
    is_cancelled: impl FnMut() -> bool,
) -> Result<ContentScan> {
    let mut source = IoReader(reader);
    scan_source(
        &mut source,
        matcher,
        &mut vec![0; chunk_size.max(1)],
        limit,
        false,
        is_cancelled,
    )
}

fn scan_source(
    source: &mut impl ChunkRead,
    matcher: &ContentMatcher,
    buf: &mut [u8],
    limit: u64,
    short_read_is_eof: bool,
    is_cancelled: impl FnMut() -> bool,
) -> Result<ContentScan> {
    match &matcher.kind {
        ContentKind::Literal {
            finder,
            whole_words,
        } => {
            if finder.len() == 0 {
                return Ok(ContentScan::Matched(ContentMatch {
                    position: ContentPosition::START,
                    excerpt: None,
                }));
            }
            let overlap = if *whole_words {
                finder.len()
            } else {
                finder.len().saturating_sub(1)
            };
            if buf.len() > overlap {
                drive_literal_inplace(
                    source,
                    finder,
                    *whole_words,
                    overlap,
                    buf,
                    limit,
                    short_read_is_eof,
                    is_cancelled,
                )
            } else {
                let mut literal = LiteralScan::new(finder, *whole_words);
                drive(source, &mut literal, buf, limit, is_cancelled)
            }
        }
        ContentKind::Regex(regex) => {
            let mut lines = RegexScan::new(regex);
            drive(source, &mut lines, buf, limit, is_cancelled)
        }
    }
}

/// Zero-allocation, zero-copy literal scan in-place inside `buf`.
///
/// Slides only the `overlap` tail bytes when `buf` fills up instead of
/// copying every chunk into a per-file `carry: Vec<u8>`, and skips all
/// line/column counting on non-matching single-buffer files.
#[allow(clippy::too_many_arguments)]
fn drive_literal_inplace(
    handle: &mut impl ChunkRead,
    finder: &LiteralFinder,
    whole_words: bool,
    overlap: usize,
    buf: &mut [u8],
    limit: u64,
    short_read_is_eof: bool,
    mut is_cancelled: impl FnMut() -> bool,
) -> Result<ContentScan> {
    let chunk_cap = buf.len();
    debug_assert!(chunk_cap > overlap);
    let needle_len = finder.len();
    let mut inspected: u64 = 0;
    let mut probed = 0usize;
    let mut utf8 = Utf8Check::default();
    let mut matched: Option<ContentMatch> = None;
    let mut remaining_bom: Option<&[u8]> = Some(b"\xEF\xBB\xBF");
    let mut win_len = 0usize;
    let mut scanned_up_to = 0usize;
    let mut position = ContentPosition::START;
    let mut context: Option<u8> = None;

    let outcome = loop {
        if is_cancelled() {
            return Ok(ContentScan::Cancelled);
        }
        if matched.is_some() {
            win_len = 0;
            scanned_up_to = 0;
        } else if win_len == chunk_cap {
            let keep_from = win_len - overlap;
            position = position.after(&buf[..keep_from]);
            if overlap > 0 {
                context = Some(buf[keep_from - 1]);
            }
            buf.copy_within(keep_from..win_len, 0);
            win_len = overlap;
            scanned_up_to = overlap;
        }
        let requested = chunk_cap - win_len;
        let read = handle.read_chunk(&mut buf[win_len..chunk_cap])?;
        if read == 0 {
            if matched.is_none() && whole_words && win_len > 0 {
                let from = scanned_up_to.saturating_sub(overlap);
                if let Some(start) =
                    window_match_from(&buf[..win_len], finder, true, context, true, from)
                {
                    matched = Some(position.found(&buf[..win_len], start, start + needle_len));
                }
            }
            break if let Some(found) = matched {
                ContentScan::Matched(found)
            } else if utf8.finish() {
                ContentScan::NotFound
            } else {
                ContentScan::InvalidEncoding
            };
        }
        let allowed = limit.saturating_sub(inspected);
        let take = usize::try_from(allowed).map_or(read, |allowed| allowed.min(read));
        let over = take < read;
        let reached_eof = short_read_is_eof && !over && read < requested;
        inspected = inspected.saturating_add(take as u64);
        let chunk = &buf[win_len..win_len + take];
        if let Some(remaining) = remaining_bom.filter(|bytes| !bytes.is_empty()) {
            let prefix = &chunk[..chunk.len().min(remaining.len())];
            remaining_bom = remaining.strip_prefix(prefix);
        }
        if probed < BINARY_PROBE {
            let probe = &chunk[..take.min(BINARY_PROBE - probed)];
            if memchr::memchr(0, probe).is_some() {
                return Ok(ContentScan::Binary);
            }
            probed += probe.len();
        }
        let new_win_len = win_len + take;
        if matched.is_none() {
            utf8.feed(chunk);
            let from = scanned_up_to.saturating_sub(overlap);
            if let Some(start) = window_match_from(
                &buf[..new_win_len],
                finder,
                whole_words,
                context,
                reached_eof,
                from,
            ) {
                matched = Some(position.found(&buf[..new_win_len], start, start + needle_len));
            }
        }
        win_len = new_win_len;
        scanned_up_to = new_win_len;
        if over {
            break matched.map_or(ContentScan::OverLimit, ContentScan::Matched);
        }
        if reached_eof {
            break if let Some(found) = matched {
                ContentScan::Matched(found)
            } else if utf8.finish() {
                ContentScan::NotFound
            } else {
                ContentScan::InvalidEncoding
            };
        }
        if probed >= BINARY_PROBE {
            if let Some(found) = matched.take() {
                break ContentScan::Matched(found);
            }
        }
    };
    Ok(match (outcome, remaining_bom) {
        (ContentScan::Matched(mut found), Some([])) if found.position.line == 1 => {
            found.position.column = found.position.column.saturating_sub(1).max(1);
            ContentScan::Matched(found)
        }
        (outcome, _) => outcome,
    })
}

/// Whether the file holds the needle — [`content_scan`] reduced to a match.
#[cfg(test)]
pub(crate) fn content_contains(
    handle: &mut ReadHandle,
    matcher: &ContentMatcher,
    chunk_size: usize,
    is_cancelled: impl FnMut() -> bool,
) -> Result<bool> {
    Ok(matches!(
        content_scan(
            handle,
            matcher,
            &mut vec![0; chunk_size.max(1)],
            u64::MAX,
            is_cancelled
        )?,
        ContentScan::Matched(_)
    ))
}

/// One content mode's matcher over a stream fed chunk by chunk.
trait StreamMatch {
    /// Take the next chunk and return a completed match's start.
    fn feed(&mut self, chunk: &[u8]) -> Option<ContentMatch>;
    /// Check for a match in bytes held back until the stream ended.
    fn finish(&mut self) -> Option<ContentMatch>;
}

/// What every content mode shares: cancel polling before each read, the
/// scan limit, the binary probe and UTF-8 validation. A match found before
/// the probe completes waits for it, so the verdict never depends on chunk
/// size.
fn drive(
    handle: &mut impl ChunkRead,
    matcher: &mut dyn StreamMatch,
    buf: &mut [u8],
    limit: u64,
    mut is_cancelled: impl FnMut() -> bool,
) -> Result<ContentScan> {
    debug_assert!(!buf.is_empty());
    let mut inspected: u64 = 0;
    // Leading bytes proven NUL-free so far.
    let mut probed = 0usize;
    let mut utf8 = Utf8Check::default();
    let mut matched = None;
    // Keep matching against the original bytes, but track whether a UTF-8
    // BOM starts the file so reported columns agree with the viewer.
    let mut remaining_bom: Option<&[u8]> = Some(b"\xEF\xBB\xBF");
    let outcome = loop {
        if is_cancelled() {
            return Ok(ContentScan::Cancelled);
        }
        let read = handle.read_chunk(buf)?;
        if read == 0 {
            break if let Some(position) = matched.or_else(|| matcher.finish()) {
                ContentScan::Matched(position)
            } else if utf8.finish() {
                ContentScan::NotFound
            } else {
                ContentScan::InvalidEncoding
            };
        }
        // Bytes past the limit are never inspected.
        let allowed = limit.saturating_sub(inspected);
        let take = usize::try_from(allowed).map_or(read, |allowed| allowed.min(read));
        let over = take < read;
        inspected = inspected.saturating_add(take as u64);
        let chunk = &buf[..take];
        if let Some(remaining) = remaining_bom.filter(|bytes| !bytes.is_empty()) {
            let prefix = &chunk[..chunk.len().min(remaining.len())];
            remaining_bom = remaining.strip_prefix(prefix);
        }
        if probed < BINARY_PROBE {
            let probe = &chunk[..take.min(BINARY_PROBE - probed)];
            if memchr::memchr(0, probe).is_some() {
                return Ok(ContentScan::Binary);
            }
            probed += probe.len();
        }
        if matched.is_none() {
            utf8.feed(chunk);
            matched = matcher.feed(chunk);
        }
        if over {
            break matched.map_or(ContentScan::OverLimit, ContentScan::Matched);
        }
        if probed >= BINARY_PROBE {
            if let Some(position) = matched.take() {
                break ContentScan::Matched(position);
            }
        }
    };
    Ok(match (outcome, remaining_bom) {
        (ContentScan::Matched(mut found), Some([])) if found.position.line == 1 => {
            found.position.column = found.position.column.saturating_sub(1).max(1);
            ContentScan::Matched(found)
        }
        (outcome, _) => outcome,
    })
}

/// Streaming UTF-8 validation: a sequence split across chunks is held (at
/// most 3 bytes) until the next chunk completes it.
#[derive(Default)]
struct Utf8Check {
    pending: [u8; 4],
    pending_len: usize,
    invalid: bool,
}

impl Utf8Check {
    fn feed(&mut self, mut bytes: &[u8]) {
        if self.invalid {
            return;
        }
        if self.pending_len > 0 {
            // Complete the held sequence (its lead byte fixes its width).
            let width: usize = match self.pending[0] {
                0xF0..=0xF4 => 4,
                0xE0..=0xEF => 3,
                _ => 2,
            };
            let take = width.saturating_sub(self.pending_len).min(bytes.len());
            let mut joined = [0u8; 4];
            joined[..self.pending_len].copy_from_slice(&self.pending[..self.pending_len]);
            joined[self.pending_len..self.pending_len + take].copy_from_slice(&bytes[..take]);
            let joined_len = self.pending_len + take;
            match std::str::from_utf8(&joined[..joined_len]) {
                Ok(_) => self.pending_len = 0,
                Err(err) if err.error_len().is_none() => {
                    // Still incomplete: every byte of this chunk was taken.
                    self.pending = joined;
                    self.pending_len = joined_len;
                    return;
                }
                Err(_) => {
                    self.invalid = true;
                    return;
                }
            }
            bytes = &bytes[take..];
        }
        if let Err(err) = std::str::from_utf8(bytes) {
            if err.error_len().is_some() {
                self.invalid = true;
            } else {
                let rest = &bytes[err.valid_up_to()..];
                self.pending[..rest.len()].copy_from_slice(rest);
                self.pending_len = rest.len();
            }
        }
    }

    /// Whether everything fed was valid UTF-8 (a sequence still held at the
    /// end was cut off: invalid).
    fn finish(&self) -> bool {
        !self.invalid && self.pending_len == 0
    }
}

/// [`ContentMatcher::new`]'s literal scan: search the overlap carry plus
/// each chunk.
struct LiteralScan<'a> {
    finder: &'a LiteralFinder,
    whole_words: bool,
    overlap: usize,
    carry: Vec<u8>,
    /// Position at the start of `carry`.
    position: ContentPosition,
    /// Byte immediately before `carry` in the stream (`None` at stream
    /// start) — the left word-boundary context for a match at the carry's
    /// first byte.
    context: Option<u8>,
}

impl<'a> LiteralScan<'a> {
    fn new(finder: &'a LiteralFinder, whole_words: bool) -> Self {
        let needle_len = finder.len();
        Self {
            finder,
            whole_words,
            // Whole-word needs one extra byte of overlap: a match whose
            // needle ends exactly at a window's end has an undecidable right
            // boundary until the next chunk arrives, so the FULL match must
            // survive in the carry.
            overlap: if whole_words {
                needle_len
            } else {
                needle_len.saturating_sub(1)
            },
            carry: Vec::new(),
            position: ContentPosition::START,
            context: None,
        }
    }
}

impl StreamMatch for LiteralScan<'_> {
    fn feed(&mut self, chunk: &[u8]) -> Option<ContentMatch> {
        // Search window = overlap carry + this chunk (bytes; no UTF-8 slice).
        let window = &mut self.carry;
        window.extend_from_slice(chunk);
        if let Some(start) =
            window_match(window, self.finder, self.whole_words, self.context, false)
        {
            return Some(
                self.position
                    .found(window, start, start + self.finder.len()),
            );
        }
        // On a miss, keep a suffix long enough for the next chunk to
        // complete a match, and remember the byte just before it for
        // left-boundary checks.
        let overlap = self.overlap;
        if window.len() > overlap {
            let keep_from = window.len() - overlap;
            self.position = self.position.after(&window[..keep_from]);
            if overlap > 0 {
                self.context = Some(window[keep_from - 1]);
            }
            window.copy_within(keep_from.., 0);
            window.truncate(overlap);
        }
        None
    }

    fn finish(&mut self) -> Option<ContentMatch> {
        // Stream end: the carry's right edge is a word boundary. Deferred
        // whole-word matches (needle flush against the last window's end)
        // sit at the carry's start and are decided here.
        window_match(
            &self.carry,
            self.finder,
            self.whole_words,
            self.context,
            true,
        )
        .map(|start| {
            self.position
                .found(&self.carry, start, start + self.finder.len())
        })
    }
}

/// [`ContentMatcher::regex`]'s scan: split the stream into lines (at most
/// [`REGEX_LINE_MAX_BYTES`] each) and test each one.
struct RegexScan<'a> {
    regex: &'a Regex,
    /// The current line so far (never its `\n`), reused line to line.
    line: Vec<u8>,
    /// Position at the start of the buffered piece of the current line.
    position: ContentPosition,
    /// There is no final piece if the line ends after a full piece.
    flushed: bool,
}

impl<'a> RegexScan<'a> {
    fn new(regex: &'a Regex) -> Self {
        Self {
            regex,
            line: Vec::new(),
            position: ContentPosition::START,
            flushed: false,
        }
    }

    fn push_line_bytes(&mut self, mut bytes: &[u8]) -> Option<ContentMatch> {
        while !bytes.is_empty() {
            let take = (REGEX_LINE_MAX_BYTES - self.line.len()).min(bytes.len());
            self.line.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            if self.line.len() == REGEX_LINE_MAX_BYTES {
                if let Some(found) = self.regex.find(&self.line) {
                    return Some(self.position.found(&self.line, found.start(), found.end()));
                }
                self.position = self.position.after(&self.line);
                self.line.clear();
                self.flushed = true;
            }
        }
        None
    }

    fn match_line(&self) -> Option<ContentMatch> {
        // A trailing CR is not part of a CRLF line.
        let line = self.line.strip_suffix(b"\r").unwrap_or(&self.line);
        let found = self.regex.find(line)?;
        Some(self.position.found(line, found.start(), found.end()))
    }
}

impl StreamMatch for RegexScan<'_> {
    fn feed(&mut self, chunk: &[u8]) -> Option<ContentMatch> {
        let mut rest = chunk;
        while !rest.is_empty() {
            let (piece, ends_line) = match rest.iter().position(|&b| b == b'\n') {
                Some(end) => (&rest[..end], true),
                None => (rest, false),
            };
            rest = &rest[(piece.len() + usize::from(ends_line)).min(rest.len())..];
            if let Some(found) = self.push_line_bytes(piece) {
                return Some(found);
            }
            if ends_line {
                let found = if self.flushed && self.line.is_empty() {
                    None
                } else {
                    self.match_line()
                };
                if found.is_some() {
                    return found;
                }
                self.line.clear();
                self.flushed = false;
                self.position = self.position.after(b"\n");
            }
        }
        None
    }

    fn finish(&mut self) -> Option<ContentMatch> {
        // The last line need not end in `\n`; nothing after a final `\n` is
        // a line.
        if self.line.is_empty() {
            return None;
        }
        self.match_line()
    }
}

/// Whether `window` contains the matcher's needle. `left_context` is the
/// byte just before `window` (`None` = stream start); `right_is_stream_end`
/// marks `window`'s right edge as end-of-stream (a word boundary).
fn window_match(
    window: &[u8],
    finder: &LiteralFinder,
    whole_words: bool,
    left_context: Option<u8>,
    right_is_stream_end: bool,
) -> Option<usize> {
    window_match_from(
        window,
        finder,
        whole_words,
        left_context,
        right_is_stream_end,
        0,
    )
}

fn window_match_from(
    window: &[u8],
    finder: &LiteralFinder,
    whole_words: bool,
    left_context: Option<u8>,
    right_is_stream_end: bool,
    mut from: usize,
) -> Option<usize> {
    let len = finder.len();
    while let Some(pos) = finder.find_at(window, from) {
        if !whole_words {
            return Some(pos);
        }
        let left_ok = if pos > 0 {
            !is_word_byte(window[pos - 1])
        } else {
            left_context.is_none_or(|b| !is_word_byte(b))
        };
        // Right edge undecidable mid-stream (more bytes may follow);
        // the match survives in the carry and is retried next window.
        let right_ok = if pos + len < window.len() {
            !is_word_byte(window[pos + len])
        } else {
            right_is_stream_end
        };
        if left_ok && right_ok {
            return Some(pos);
        }
        from = pos + 1;
    }
    None
}

enum LiteralBackend {
    Memmem(Box<memchr::memmem::Finder<'static>>),
    Regex(Regex),
    Plain,
}

/// A literal byte needle, compiled once and searched many times.
///
/// Shared by find-content and viewer search so both surfaces use the same
/// ASCII-only case folding rule. Case-sensitive literals use `memchr::memmem`
/// (direct AVX2/SSE2 SIMD with zero regex cache lookup); case-insensitive
/// literals use `regex::bytes` SIMD scanning.
pub(crate) struct LiteralFinder {
    needle: Vec<u8>,
    case_sensitive: bool,
    backend: LiteralBackend,
}

impl LiteralFinder {
    pub(crate) fn new(needle: &[u8], case_sensitive: bool) -> Self {
        let backend = if needle.is_empty() {
            LiteralBackend::Plain
        } else if case_sensitive {
            LiteralBackend::Memmem(Box::new(memchr::memmem::Finder::new(needle).into_owned()))
        } else {
            match RegexBuilder::new(&literal_pattern(needle, false)).build() {
                Ok(re) => LiteralBackend::Regex(re),
                Err(_) => LiteralBackend::Plain,
            }
        };
        Self {
            needle: needle.to_vec(),
            case_sensitive,
            backend,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.needle.len()
    }

    /// The next match starting at or after `from`. Callers that need
    /// overlapping matches continue at `found + 1`.
    pub(crate) fn find_at(&self, haystack: &[u8], from: usize) -> Option<usize> {
        if from > haystack.len() {
            return None;
        }
        match &self.backend {
            LiteralBackend::Memmem(finder) => finder.find(&haystack[from..]).map(|rel| from + rel),
            LiteralBackend::Regex(regex) => {
                regex.find_at(haystack, from).map(|found| found.start())
            }
            LiteralBackend::Plain => {
                scan_literal(haystack, &self.needle, self.case_sensitive, from)
            }
        }
    }

    #[cfg(test)]
    fn is_compiled(&self) -> bool {
        !matches!(self.backend, LiteralBackend::Plain)
    }
}

/// A Unicode-off pattern matching exactly `needle`'s bytes: ASCII
/// alphanumerics as themselves (so `(?i)` folds the letters, ASCII only),
/// every other byte as `\xNN` — never a metacharacter, and valid for bytes
/// that are not UTF-8 on their own.
fn literal_pattern(needle: &[u8], case_sensitive: bool) -> String {
    let mut pattern = String::from(if case_sensitive { "(?-u)" } else { "(?i-u)" });
    for &byte in needle {
        if byte.is_ascii_alphanumeric() {
            pattern.push(char::from(byte));
        } else {
            let _ = write!(pattern, "\\x{byte:02X}");
        }
    }
    pattern
}

fn bytes_equal(a: &[u8], b: &[u8], case_sensitive: bool) -> bool {
    if case_sensitive {
        a == b
    } else {
        a.eq_ignore_ascii_case(b)
    }
}

/// Per-position literal compare — the fallback when there is no compiled
/// pattern (empty needle, or one the regex size limit refused).
fn scan_literal(
    haystack: &[u8],
    needle: &[u8],
    case_sensitive: bool,
    from: usize,
) -> Option<usize> {
    if needle.is_empty() {
        return (from <= haystack.len()).then_some(from);
    }
    if needle.len() > haystack.len() || from > haystack.len() - needle.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&position| {
        bytes_equal(
            &haystack[position..position + needle.len()],
            needle,
            case_sensitive,
        )
    })
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_vfs::ReadSource;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct SliceSource {
        data: Vec<u8>,
        pos: usize,
        max_chunk: usize,
    }

    impl ReadSource for SliceSource {
        fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
            let cap = buf.len().min(self.max_chunk);
            let remain = self.data.len().saturating_sub(self.pos);
            let take = remain.min(cap);
            buf[..take].copy_from_slice(&self.data[self.pos..self.pos + take]);
            self.pos += take;
            Ok(take)
        }
    }

    fn handle(data: &[u8], max_chunk: usize) -> ReadHandle {
        ReadHandle::new(Box::new(SliceSource {
            data: data.to_vec(),
            pos: 0,
            max_chunk,
        }))
    }

    fn scan(handle: &mut ReadHandle, needle: &str, chunk_size: usize) -> bool {
        scan_with(handle, needle, chunk_size, ContentMatchOptions::default())
    }

    fn scan_with(
        handle: &mut ReadHandle,
        needle: &str,
        chunk_size: usize,
        options: ContentMatchOptions,
    ) -> bool {
        let matcher = ContentMatcher::new(needle, options);
        content_contains(handle, &matcher, chunk_size, || false).expect("scan")
    }

    #[test]
    fn excerpts_keep_complete_scalars_at_clip_and_overlap_boundaries() {
        let prefix = format!("{}x", "é".repeat(36));
        let input = format!("{prefix}needle{}", "界".repeat(60));
        let matcher = ContentMatcher::new("needle", ContentMatchOptions::default());
        for chunk in [input.len(), prefix.len() + 1, prefix.len() + 7, 3] {
            let mut reader = handle(input.as_bytes(), chunk);
            let scan =
                content_scan(&mut reader, &matcher, &mut [0; 512], u64::MAX, || false).unwrap();
            let ContentScan::Matched(found) = scan else {
                panic!("expected a match")
            };
            let excerpt = found.excerpt.unwrap();
            assert!(prefix.ends_with(&excerpt.before));
            assert_eq!(excerpt.matched, "needle");
            assert!("界".repeat(60).starts_with(&excerpt.after));
            assert!(excerpt.before.len() + excerpt.matched.len() + excerpt.after.len() <= 192);
        }
    }

    /// The speed of the whole scan rests on this: a needle that silently
    /// fell back to the per-position compare would still pass every
    /// correctness test while running ~20x slower.
    #[test]
    fn literal_finder_compiles_every_non_empty_needle() {
        for needle in ["needle", "a.b(*[", "\\x41", "€uro", " ", "ÿ"] {
            for case_sensitive in [true, false] {
                assert!(
                    LiteralFinder::new(needle.as_bytes(), case_sensitive).is_compiled(),
                    "{needle:?} (case_sensitive={case_sensitive}) fell back to the plain scan"
                );
            }
        }
        // Raw non-UTF-8 bytes too (the viewer passes bytes, not text).
        assert!(LiteralFinder::new(&[0xFF, 0x00, b'a'], false).is_compiled());
    }

    #[test]
    fn literal_finder_treats_regex_syntax_as_literal_bytes() {
        let finder = LiteralFinder::new(b"a.b(*", true);
        assert_eq!(finder.find_at(b"axb(* a.b(*", 0), Some(6));
        let finder = LiteralFinder::new(b"\\x41", true);
        assert_eq!(finder.find_at(b"A \\x41", 0), Some(2));
    }

    #[test]
    fn literal_finder_folds_ascii_only() {
        let finder = LiteralFinder::new("€URO".as_bytes(), false);
        assert_eq!(finder.find_at("x€uro".as_bytes(), 0), Some(1));
        let finder = LiteralFinder::new("É".as_bytes(), false);
        assert_eq!(
            finder.find_at("é".as_bytes(), 0),
            None,
            "case folding stays ASCII-only"
        );
        let finder = LiteralFinder::new(b"Needle", true);
        assert_eq!(finder.find_at(b"needle Needle", 0), Some(7));
    }

    /// Viewer search walks every match by restarting at `found + 1`.
    #[test]
    fn literal_finder_finds_overlapping_matches_and_bounds_from() {
        let finder = LiteralFinder::new(b"aa", true);
        let hits = [0, 1, 2, 3, 4, 5].map(|from| finder.find_at(b"aaaa", from));
        assert_eq!(hits, [Some(0), Some(1), Some(2), None, None, None]);
        let empty = LiteralFinder::new(b"", true);
        assert_eq!(empty.find_at(b"ab", 1), Some(1));
        assert_eq!(empty.find_at(b"ab", 3), None);
    }

    /// git's rule: a NUL byte in the first 8 KiB makes the file binary —
    /// never a hit, wherever the needle sits and whatever the chunk size.
    #[test]
    fn a_nul_byte_in_the_first_8_kib_makes_the_file_binary() {
        let needle_then_nul = b"needle \0".to_vec();
        let nul_then_needle = b"\0 needle".to_vec();
        let mut nul_ending_the_probe = vec![b' '; BINARY_PROBE - 1];
        nul_ending_the_probe.push(0);
        nul_ending_the_probe.extend_from_slice(b"needle");
        let mut nul_past_the_probe = b"needle".to_vec();
        nul_past_the_probe.resize(BINARY_PROBE, b' ');
        nul_past_the_probe.push(0);
        for chunk in [1, 3, 64, 64 * 1024] {
            for binary in [&needle_then_nul, &nul_then_needle, &nul_ending_the_probe] {
                assert!(
                    !scan(&mut handle(binary, chunk), "needle", chunk),
                    "binary file matched at chunk size {chunk}"
                );
            }
            assert!(
                scan(&mut handle(&nul_past_the_probe, chunk), "needle", chunk),
                "a NUL past the probe leaves the file text (chunk size {chunk})"
            );
        }
    }

    /// Skipping is the point: a binary file costs one chunk, not a full read.
    #[test]
    fn a_binary_file_is_not_read_past_its_first_chunk() {
        struct Counting {
            data: Vec<u8>,
            pos: usize,
            read: Arc<AtomicUsize>,
        }
        impl ReadSource for Counting {
            fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
                let take = buf.len().min(self.data.len() - self.pos);
                buf[..take].copy_from_slice(&self.data[self.pos..self.pos + take]);
                self.pos += take;
                self.read.fetch_add(take, Ordering::SeqCst);
                Ok(take)
            }
        }
        let mut data = vec![0u8];
        data.resize(1 << 20, b'a');
        let read = Arc::new(AtomicUsize::new(0));
        let mut h = ReadHandle::new(Box::new(Counting {
            data,
            pos: 0,
            read: Arc::clone(&read),
        }));
        assert!(!scan(&mut h, "needle", 4096));
        assert_eq!(read.load(Ordering::SeqCst), 4096);
    }

    #[test]
    fn non_ascii_needle_matches_across_chunk_boundaries() {
        let data = "xx€UROyy".as_bytes();
        for chunk in 1..=data.len() {
            let mut h = handle(data, chunk);
            assert!(scan(&mut h, "€uro", chunk), "chunk size {chunk}");
        }
    }

    const CASE_SENSITIVE: ContentMatchOptions = ContentMatchOptions {
        case_sensitive: true,
        whole_words: false,
    };

    const WHOLE_WORDS: ContentMatchOptions = ContentMatchOptions {
        case_sensitive: false,
        whole_words: true,
    };

    #[test]
    fn finds_needle_inside_single_chunk() {
        let mut h = handle(b"hello needle world", 64);
        assert!(scan(&mut h, "needle", 64));
    }

    #[test]
    fn finds_needle_across_chunk_boundary() {
        let mut h = handle(b"xxNEEDLEyy", 4);
        assert!(scan(&mut h, "NEEDLE", 4));
    }

    #[test]
    fn misses_when_absent() {
        let mut h = handle(b"xxNExxEDLEyy", 4);
        assert!(!scan(&mut h, "NEEDLE", 4));
    }

    /// Regression: overlap carry used to slice a `String` with a byte length
    /// that can land mid-UTF-8 codepoint (`€` = 3 bytes, overlap = 1).
    #[test]
    fn overlap_carry_survives_multibyte_utf8_at_chunk_boundary() {
        // First 3-byte chunk is exactly `€`; needle "xy" → overlap 1.
        // String slicing at `len - 1` would panic mid-codepoint.
        let data = "€xy".as_bytes();
        let mut h = handle(data, 3);
        assert!(
            scan(&mut h, "xy", 3),
            "must still find needle after a multi-byte prefix chunk"
        );
    }

    #[test]
    fn cancel_between_chunks_aborts_without_match() {
        // Payload has the needle only after the first chunk; cancel fires
        // before the second read so a correct poll must not report a hit.
        let mut h = handle(b"xxxxNEEDLE", 4);
        let mut polls = 0usize;
        let matcher = ContentMatcher::new("NEEDLE", ContentMatchOptions::default());
        let found = content_contains(&mut h, &matcher, 4, || {
            polls += 1;
            // First poll (before first read) continues; subsequent polls cancel.
            polls > 1
        })
        .expect("scan");
        assert!(
            !found,
            "cancel observed between chunks must abort as non-match"
        );
    }

    #[test]
    fn case_insensitive_is_the_default() {
        let mut h = handle(b"xxNEEDLEyy", 4);
        assert!(scan(&mut h, "needle", 4), "default must fold ASCII case");
    }

    #[test]
    fn case_sensitive_requires_exact_bytes() {
        let mut h = handle(b"xxNEEDLEyy", 64);
        assert!(!scan_with(&mut h, "needle", 64, CASE_SENSITIVE));
        let mut h = handle(b"xxNEEDLEyy", 4);
        assert!(
            scan_with(&mut h, "NEEDLE", 4, CASE_SENSITIVE),
            "exact-case match must survive chunking"
        );
    }

    #[test]
    fn whole_words_rejects_embedded_matches() {
        let mut h = handle(b"concatenation", 64);
        assert!(!scan_with(&mut h, "cat", 64, WHOLE_WORDS));
        let mut h = handle(b"the cat sat", 64);
        assert!(scan_with(&mut h, "cat", 64, WHOLE_WORDS));
        // `_` and digits are word bytes: no boundary there.
        let mut h = handle(b"my_cat cat9", 64);
        assert!(!scan_with(&mut h, "cat", 64, WHOLE_WORDS));
    }

    #[test]
    fn whole_words_stream_edges_are_boundaries() {
        let mut h = handle(b"cat", 64);
        assert!(
            scan_with(&mut h, "cat", 64, WHOLE_WORDS),
            "start+end of stream count as boundaries"
        );
        let mut h = handle(b"a cat", 2);
        assert!(scan_with(&mut h, "cat", 2, WHOLE_WORDS));
    }

    /// Needle flush against a chunk end: the right boundary is undecidable
    /// until the next chunk (or EOF) arrives — both outcomes.
    #[test]
    fn whole_words_match_at_chunk_end_is_decided_by_next_chunk() {
        // "cat" ends chunk 1 (".cat"); next byte `9` is a word byte → not a
        // word match.
        let mut h = handle(b".cat9", 4);
        assert!(
            !scan_with(&mut h, "cat", 4, WHOLE_WORDS),
            "word byte after a chunk-end match must reject it"
        );
        // Same layout but the next byte is a boundary → match.
        let mut h = handle(b".cat.", 4);
        assert!(
            scan_with(&mut h, "cat", 4, WHOLE_WORDS),
            "boundary after a chunk-end match must accept it"
        );
        // Match flush against the very end of the stream.
        let mut h = handle(b".cat", 4);
        assert!(
            scan_with(&mut h, "cat", 4, WHOLE_WORDS),
            "stream end after a chunk-end match must accept it"
        );
    }

    /// Left boundary straddling the carry: the byte before the match lives in
    /// the previous chunk and must come from the remembered context.
    #[test]
    fn whole_words_left_boundary_uses_previous_chunk_context() {
        // Chunks "acat" | "." : at the second window the match sits at the
        // carry's start, so its left byte ('a') only exists as context.
        let mut h = handle(b"acat.", 4);
        assert!(
            !scan_with(&mut h, "cat", 4, WHOLE_WORDS),
            "left word byte remembered across chunks must reject the match"
        );
        let mut h = handle(b".cat.", 4);
        assert!(
            scan_with(&mut h, "cat", 4, WHOLE_WORDS),
            "left boundary remembered across chunks must accept the match"
        );
    }

    #[test]
    fn whole_words_honours_case_folding() {
        let mut h = handle(b"a Cat sat", 64);
        assert!(
            scan_with(&mut h, "cat", 64, WHOLE_WORDS),
            "whole-word must still fold ASCII case by default"
        );
    }

    struct CountingDiskSlice<'a> {
        bytes: &'a [u8],
        pos: usize,
        reads: usize,
    }

    impl ChunkRead for CountingDiskSlice<'_> {
        fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
            self.reads += 1;
            let n = (self.bytes.len() - self.pos).min(buf.len());
            buf[..n].copy_from_slice(&self.bytes[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    #[test]
    fn short_read_is_eof_skips_second_read_and_matches_exact_verdicts() {
        let cases: &[(&[u8], &str, bool)] = &[
            (b"hello world", "world", false),
            (b"hello world", "world", true),
            (b"hello world", "missing", false),
            (b"hello\x00world", "world", false),
            (b"\xff\xfehello", "missing", false),
            (b"1234567890abcdef", "abcdef", false), // exact buffer len (16) -> still issues 2nd EOF read
            (b"1234567890abcdef", "missing", false),
            (b"0123456789abcdef_tail_cat", "cat", true), // spans buffer boundary + whole-word at EOF
            (b"0123456789abcdef_tail_cats", "cat", true),
        ];
        for &(data, needle, whole_words) in cases {
            let matcher = ContentMatcher::new(
                needle,
                ContentMatchOptions {
                    case_sensitive: true,
                    whole_words,
                },
            );
            let mut slow_src = CountingDiskSlice {
                bytes: data,
                pos: 0,
                reads: 0,
            };
            let mut fast_src = CountingDiskSlice {
                bytes: data,
                pos: 0,
                reads: 0,
            };
            let mut slow_buf = vec![0u8; 16];
            let mut fast_buf = vec![0u8; 16];
            let slow = scan_source(
                &mut slow_src,
                &matcher,
                &mut slow_buf,
                u64::MAX,
                false,
                || false,
            )
            .unwrap();
            let fast = scan_source(
                &mut fast_src,
                &matcher,
                &mut fast_buf,
                u64::MAX,
                true,
                || false,
            )
            .unwrap();
            assert_eq!(
                fast, slow,
                "data={data:?} needle={needle:?} whole_words={whole_words}"
            );
            if data.len() < 16 {
                assert_eq!(
                    fast_src.reads, 1,
                    "sub-buffer file should complete in one read when short_read_is_eof is true"
                );
                assert!(
                    slow_src.reads >= fast_src.reads,
                    "non-disk path must read at least as many times"
                );
            }
        }
    }
}
