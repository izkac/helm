//! Fixed-stride hex dump windows.

use crate::error::Result;

use super::session::ViewerSession;

/// Bytes per hex dump row.
pub const HEX_STRIDE: u64 = 16;

/// One hex dump row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HexRow {
    /// Absolute file byte offset of the first byte in this row.
    pub offset: u64,
    /// Space-separated hex byte pairs (e.g. `"48 65 6c 6c 6f"`).
    pub hex: String,
    /// ASCII gutter (printable 0x20..=0x7e, else `.`).
    pub ascii: String,
}

/// Bounded hex window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HexWindow {
    pub rows: Vec<HexRow>,
}

/// `offset` is a **row** index; `len` is the number of rows to return.
pub(super) fn query_window(session: &ViewerSession, offset: u64, len: u32) -> Result<HexWindow> {
    if len == 0 || session.file_size() == 0 {
        return Ok(HexWindow { rows: Vec::new() });
    }

    let start_byte = offset.saturating_mul(HEX_STRIDE);
    if start_byte >= session.file_size() {
        return Ok(HexWindow { rows: Vec::new() });
    }

    let row_count = len as u64;
    let need = row_count
        .saturating_mul(HEX_STRIDE)
        .min(session.file_size().saturating_sub(start_byte));

    let mut handle = session.open_handle()?;
    session.skip_bytes(&mut handle, start_byte)?;

    let mut buf = vec![0u8; session.chunk_size()];
    let mut data = Vec::with_capacity(need.min(session.chunk_size() as u64) as usize);
    let mut remaining = need;
    while remaining > 0 {
        let want = (buf.len() as u64).min(remaining) as usize;
        let n = handle.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
        remaining -= n as u64;
    }

    let mut rows = Vec::new();
    let mut pos = 0usize;
    let mut abs = start_byte;
    while pos < data.len() && rows.len() < len as usize {
        let end = (pos + HEX_STRIDE as usize).min(data.len());
        let chunk = &data[pos..end];
        rows.push(format_row(abs, chunk));
        abs += chunk.len() as u64;
        pos = end;
    }

    Ok(HexWindow { rows })
}

fn format_row(offset: u64, bytes: &[u8]) -> HexRow {
    let mut hex = String::with_capacity(bytes.len() * 3);
    let mut ascii = String::with_capacity(bytes.len());
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 {
            hex.push(' ');
        }
        hex.push_str(&format!("{b:02x}"));
        if (0x20..=0x7e).contains(&b) {
            ascii.push(b as char);
        } else {
            ascii.push('.');
        }
    }
    HexRow { offset, hex, ascii }
}
