//! Everything 1.4 QUERY2W wire format.
//! https://www.voidtools.com/support/everything/sdk/ipc/

use super::{IndexError, QueryEnd};

const FULL_PATH_AND_NAME: u32 = 4;
const SORT_NAME_ASCENDING: u32 = 1;
pub(super) const QUERY_REPLY: usize = 1;
const HEADER_BYTES: usize = 20;
const ITEM_BYTES: usize = 8;
const MAX_PATH_UNITS: usize = 32_767;

pub(super) fn encode_query(reply_hwnd: u32, max_results: u32, search: &str) -> Vec<u8> {
    let fields = [
        reply_hwnd,
        QUERY_REPLY as u32,
        0, // Case, whole-word, path and regex matching are off.
        0, // Start at the first result.
        max_results,
        FULL_PATH_AND_NAME,
        SORT_NAME_ASCENDING,
    ];
    let mut bytes: Vec<_> = fields.into_iter().flat_map(u32::to_le_bytes).collect();
    bytes.extend(search.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    bytes
}

pub(super) struct Reply<'a> {
    bytes: &'a [u8],
    table_end: usize,
    deliver: usize,
    limited: bool,
}

impl Reply<'_> {
    pub(super) fn paths(&self) -> impl Iterator<Item = Result<Vec<u16>, IndexError>> + '_ {
        (0..self.deliver).map(|item| self.path(item))
    }

    pub(super) fn end(&self) -> QueryEnd {
        if self.limited {
            QueryEnd::LimitReached
        } else {
            QueryEnd::Exhausted
        }
    }

    fn path(&self, item: usize) -> Result<Vec<u16>, IndexError> {
        let offset = dword(self.bytes, HEADER_BYTES + ITEM_BYTES * item + 4)? as usize;
        let data = self
            .bytes
            .get(offset..)
            .filter(|_| offset >= self.table_end)
            .ok_or(IndexError::InvalidOutput("invalid QUERY2W path offset"))?;
        let units = dword(data, 0)? as usize;
        if units > MAX_PATH_UNITS {
            return Err(IndexError::InvalidOutput("QUERY2W path is too long"));
        }
        let (path, terminator) = data[4..]
            .split_at_checked(units * 2)
            .ok_or(IndexError::InvalidOutput("truncated QUERY2W path"))?;
        if !terminator.starts_with(&[0, 0]) {
            return Err(IndexError::InvalidOutput("missing QUERY2W path terminator"));
        }
        let path: Vec<u16> = path
            .as_chunks()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        if path.contains(&0) || !is_absolute(&path) {
            return Err(IndexError::InvalidOutput("invalid absolute QUERY2W path"));
        }
        // Keep native Windows names verbatim, including unpaired surrogates.
        Ok(path)
    }
}

/// Decode the reply header and expose paths one at a time without requiring Win32.
pub(super) fn decode_reply(bytes: &[u8], limit: usize) -> Result<Reply<'_>, IndexError> {
    let total = dword(bytes, 0)? as usize;
    let count = dword(bytes, 4)? as usize;
    let offset = dword(bytes, 8)?;
    let fields = dword(bytes, 12)?;
    let max_results = limit.saturating_add(1);
    let Some(table_bytes) = bytes.len().checked_sub(HEADER_BYTES) else {
        return Err(IndexError::InvalidOutput("truncated QUERY2W header"));
    };
    if offset != 0
        || fields != FULL_PATH_AND_NAME
        || count != total.min(max_results)
        || count > table_bytes / ITEM_BYTES
    {
        return Err(IndexError::InvalidOutput("invalid QUERY2W result table"));
    }
    let reply = Reply {
        bytes,
        table_end: HEADER_BYTES + ITEM_BYTES * count,
        deliver: count.min(limit),
        limited: count > limit,
    };
    if reply.limited {
        // The extra record establishes truncation but is never sent to the sink.
        reply.path(limit)?;
    }
    Ok(reply)
}

fn dword(bytes: &[u8], offset: usize) -> Result<u32, IndexError> {
    bytes
        .get(offset..)
        .and_then(|tail| tail.first_chunk::<4>())
        .copied()
        .map(u32::from_le_bytes)
        .ok_or(IndexError::InvalidOutput("truncated QUERY2W field"))
}

fn is_absolute(path: &[u16]) -> bool {
    const SLASH: u16 = b'\\' as u16;
    const QUESTION: u16 = b'?' as u16;
    let disk = |path: &[u16]| matches!(path, [letter, 58, SLASH, ..] if u8::try_from(*letter).is_ok_and(|c| c.is_ascii_alphabetic()));
    let unc = |path: &[u16]| {
        let mut parts = path.split(|&unit| unit == SLASH);
        parts.next().is_some_and(|part| !part.is_empty())
            && parts.next().is_some_and(|part| !part.is_empty())
    };
    match path {
        [SLASH, SLASH, QUESTION, SLASH, 85, 78, 67, SLASH, rest @ ..] => unc(rest),
        [SLASH, SLASH, QUESTION, SLASH, rest @ ..] => disk(rest),
        [SLASH, SLASH, rest @ ..] => unc(rest),
        _ => disk(path),
    }
}
