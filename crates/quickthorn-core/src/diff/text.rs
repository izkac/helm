use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::AtomicBool;

use quickthorn_api::{DiffBinaryReason, DiffEncoding, DiffLine, DiffTextRow};
use quickthorn_vfs::ReadHandle;

use super::binary::{check_cancel, read, ReadFailure, CHUNK_BYTES};
use super::TextOptions;

pub(crate) const MAX_TEXT_BYTES: usize = 32 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 8 * 1024;
const MAX_LINES: usize = 256 * 1024;
const MAX_WORK: usize = 1_000_000;

pub(super) struct TextSource {
    encoding: DiffEncoding,
    text: String,
    lines: Vec<Range<usize>>,
}

pub(super) fn read_text(
    side: usize,
    mut handle: ReadHandle,
    limit: usize,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64),
) -> Result<Result<TextSource, DiffBinaryReason>, ReadFailure> {
    let mut bytes = Vec::new();
    let mut chunk = vec![0; CHUNK_BYTES];
    let mut encoding = None;
    loop {
        let want = (limit + 1 - bytes.len()).min(chunk.len());
        let n = read(side, &mut handle, &mut chunk[..want], cancel)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        progress(bytes.len() as u64);
        if bytes.len() > limit {
            return Ok(Err(DiffBinaryReason::TextSizeLimit));
        }
        if encoding.is_none() && bytes.len() >= 3 {
            encoding = Some(detect_encoding(&bytes));
        }
        if matches!(encoding, Some(DiffEncoding::Utf8 | DiffEncoding::Utf8Bom)) {
            let mut sample = &chunk[..n];
            // A split BOM may have bytes in this chunk, but none are controls.
            if sample.len() > 4096 {
                sample = &sample[..4096];
            }
            if sample.contains(&0) {
                return Ok(Err(DiffBinaryReason::BinaryContent));
            }
        }
    }
    let encoding = encoding.unwrap_or_else(|| detect_encoding(&bytes));
    Ok(decode(bytes, encoding).and_then(|text| TextSource::new(text, encoding)))
}

fn detect_encoding(bytes: &[u8]) -> DiffEncoding {
    match bytes {
        [0xef, 0xbb, 0xbf, ..] => DiffEncoding::Utf8Bom,
        [0xff, 0xfe, ..] => DiffEncoding::Utf16Le,
        [0xfe, 0xff, ..] => DiffEncoding::Utf16Be,
        _ => DiffEncoding::Utf8,
    }
}

fn decode(mut bytes: Vec<u8>, encoding: DiffEncoding) -> Result<String, DiffBinaryReason> {
    let binary = DiffBinaryReason::BinaryContent;
    match encoding {
        DiffEncoding::Utf8 | DiffEncoding::Utf8Bom => {
            if encoding == DiffEncoding::Utf8Bom {
                bytes.drain(..3);
            }
            String::from_utf8(bytes).map_err(|_| binary)
        }
        DiffEncoding::Utf16Le | DiffEncoding::Utf16Be => {
            let (units, rest) = bytes[2..].as_chunks();
            if !rest.is_empty() {
                return Err(binary);
            }
            char::decode_utf16(units.iter().map(|&pair| {
                if encoding == DiffEncoding::Utf16Le {
                    u16::from_le_bytes(pair)
                } else {
                    u16::from_be_bytes(pair)
                }
            }))
            .collect::<Result<String, _>>()
            .map_err(|_| binary)
        }
    }
}

impl TextSource {
    fn new(text: String, encoding: DiffEncoding) -> Result<Self, DiffBinaryReason> {
        let mut lines = Vec::new();
        let mut start = 0;
        for line in text.split_inclusive('\n') {
            if lines.len() == MAX_LINES {
                return Err(DiffBinaryReason::TextWorkLimit);
            }
            let content = line
                .strip_suffix('\n')
                .map_or(line, |line| line.strip_suffix('\r').unwrap_or(line));
            if content.len() > MAX_LINE_BYTES {
                return Err(DiffBinaryReason::TextLineLimit);
            }
            if content
                .bytes()
                .any(|byte| matches!(byte, 0..=8 | 11 | 14..=26 | 28..=31 | 127))
            {
                return Err(DiffBinaryReason::BinaryContent);
            }
            lines.push(start..start + content.len());
            start += line.len();
        }
        Ok(Self {
            encoding,
            text,
            lines,
        })
    }

    fn line(&self, index: usize) -> DiffLine {
        DiffLine {
            number: index as u32 + 1,
            text: self.text[self.lines[index].clone()].to_owned(),
        }
    }
}

struct Row {
    left: Option<usize>,
    right: Option<usize>,
    hunk: Option<u64>,
}

pub(super) struct TextDiff {
    sources: [TextSource; 2],
    rows: Vec<Row>,
    pub hunks: Vec<u64>,
}

impl TextDiff {
    pub(super) fn build(
        sources: [TextSource; 2],
        options: TextOptions,
        cancel: &AtomicBool,
    ) -> Result<Option<Self>, ReadFailure> {
        let mut interned = HashMap::new();
        let mut ids = [Vec::new(), Vec::new()];
        for (source, ids) in sources.iter().zip(&mut ids) {
            for (index, range) in source.lines.iter().enumerate() {
                if index.is_multiple_of(256) {
                    check_cancel(cancel)?;
                }
                let key = normalize(&source.text[range.clone()], options);
                let terminated = range.end < source.text.len();
                let id = interned.len();
                ids.push(*interned.entry((key, terminated)).or_insert(id));
            }
        }
        let [a, b] = &ids;
        let Some(matches) = matching_lines(a, b, cancel)? else {
            return Ok(None);
        };
        drop(interned);
        let mut rows = Vec::new();
        let mut hunks = Vec::new();
        let mut start = [0, 0];
        for [left, right] in matches.into_iter().chain([[a.len(), b.len()]]) {
            let count = (left - start[0]).max(right - start[1]);
            if count > 0 {
                let hunk = rows.len() as u64;
                hunks.push(hunk);
                rows.extend((0..count).map(|i| Row {
                    left: (start[0] + i < left).then_some(start[0] + i),
                    right: (start[1] + i < right).then_some(start[1] + i),
                    hunk: Some(hunk),
                }));
            }
            if left < a.len() {
                rows.push(Row {
                    left: Some(left),
                    right: Some(right),
                    hunk: None,
                });
            }
            start = [left + 1, right + 1];
        }
        Ok(Some(Self {
            sources,
            rows,
            hunks,
        }))
    }

    pub(super) fn encodings(&self) -> [DiffEncoding; 2] {
        [self.sources[0].encoding, self.sources[1].encoding]
    }

    pub(super) fn total_rows(&self) -> u64 {
        self.rows.len() as u64
    }

    pub(super) fn window(&self, offset: u64, len: u32) -> Vec<DiffTextRow> {
        let start = offset.min(self.total_rows()) as usize;
        self.rows[start..]
            .iter()
            .take(len as usize)
            .map(|row| DiffTextRow {
                left: row.left.map(|index| self.sources[0].line(index)),
                right: row.right.map(|index| self.sources[1].line(index)),
                hunk: row.hunk,
            })
            .collect()
    }
}

fn normalize(text: &str, options: TextOptions) -> Cow<'_, str> {
    match (options.ignore_whitespace, options.ignore_case) {
        (false, false) => Cow::Borrowed(text),
        (true, false) => Cow::Owned(text.chars().filter(|c| !c.is_whitespace()).collect()),
        (false, true) => Cow::Owned(text.to_lowercase()),
        (true, true) => Cow::Owned(
            text.chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
                .to_lowercase(),
        ),
    }
}

// Myers shortest edit path. Each row stores the furthest left position
// reached on its d+1 diagonals. Charge both diagonals and equal-line steps
// before storing them, so work and trace space share a hard bound.
fn matching_lines(
    left: &[usize],
    right: &[usize],
    cancel: &AtomicBool,
) -> Result<Option<Vec<[usize; 2]>>, ReadFailure> {
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut work = MAX_WORK;
    for d in 0..=left.len() + right.len() {
        check_cancel(cancel)?;
        let mut frontier = Vec::with_capacity(d + 1);
        for i in 0..=d {
            let k = diagonal(d, i);
            let mut x = trace.last().map_or(0, |previous| {
                let (prior, insertion) = step(previous, d, i);
                previous[prior] + isize::from(!insertion)
            });
            let mut y = x - k;
            while left
                .get(x as usize)
                .zip(right.get(y as usize))
                .is_some_and(|(a, b)| a == b)
            {
                if work == 0 {
                    return Ok(None);
                }
                work -= 1;
                if work.is_multiple_of(1024) {
                    check_cancel(cancel)?;
                }
                x += 1;
                y += 1;
            }
            if work == 0 {
                return Ok(None);
            }
            work -= 1;
            if x as usize >= left.len() && y as usize >= right.len() {
                return Ok(Some(backtrack(&trace, i, x, y)));
            }
            frontier.push(x);
        }
        trace.push(frontier);
    }
    Ok(None)
}

fn diagonal(distance: usize, index: usize) -> isize {
    2 * index as isize - distance as isize
}

fn step(previous: &[isize], distance: usize, index: usize) -> (usize, bool) {
    let insertion = index == 0 || (index < distance && previous[index - 1] < previous[index]);
    (if insertion { index } else { index - 1 }, insertion)
}

fn backtrack(
    trace: &[Vec<isize>],
    mut index: usize,
    mut x: isize,
    mut y: isize,
) -> Vec<[usize; 2]> {
    let mut matches = Vec::new();
    for (previous_distance, previous) in trace.iter().enumerate().rev() {
        let (prior, _) = step(previous, previous_distance + 1, index);
        let prior_x = previous[prior];
        let prior_y = prior_x - diagonal(previous_distance, prior);
        while x > prior_x && y > prior_y {
            x -= 1;
            y -= 1;
            matches.push([x as usize, y as usize]);
        }
        x = prior_x;
        y = prior_y;
        index = prior;
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        matches.push([x as usize, y as usize]);
    }
    matches.reverse();
    matches
}
