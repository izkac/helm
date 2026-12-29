//! Image magic sniff + PNG/JPEG dimension parse (metadata-first).

use crate::error::Result;

use super::session::ViewerSession;

/// Detected image container format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
}

/// Image metadata (+ optional small preview).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInfo {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    /// Present only when `file_size ≤ preview_max`.
    pub preview: Option<Vec<u8>>,
}

const SNIFF_CAP: usize = 96 * 1024;

pub(super) fn has_image_magic(session: &ViewerSession) -> Result<bool> {
    let mut handle = session.open_handle()?;
    let header = session.read_prefix(&mut handle, 16)?;
    Ok(detect_format(&header).is_some())
}

pub(super) fn sniff(session: &ViewerSession) -> Result<Option<ImageInfo>> {
    let mut handle = session.open_handle()?;
    let header = session.read_prefix(&mut handle, SNIFF_CAP.min(session.chunk_size().max(64)))?;
    // May need more than one chunk for JPEG SOF — continue up to SNIFF_CAP.
    let mut bytes = header;
    while bytes.len() < SNIFF_CAP {
        let mut buf = vec![0u8; session.chunk_size()];
        let n = handle.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
        if detect_format(&bytes).is_some() {
            if let Some(dims) = dimensions(&bytes) {
                let _ = dims;
                break;
            }
        }
    }

    let Some(format) = detect_format(&bytes) else {
        return Ok(None);
    };
    let Some((width, height)) = dimensions(&bytes) else {
        return Ok(Some(ImageInfo {
            format,
            width: 0,
            height: 0,
            preview: None,
        }));
    };

    let preview = if session.file_size() <= session.preview_max() {
        Some(read_entire_bounded(session)?)
    } else {
        None
    };

    Ok(Some(ImageInfo {
        format,
        width,
        height,
        preview,
    }))
}

fn read_entire_bounded(session: &ViewerSession) -> Result<Vec<u8>> {
    let mut handle = session.open_handle()?;
    let mut out = Vec::new();
    let mut buf = vec![0u8; session.chunk_size()];
    let limit = session.preview_max();
    while (out.len() as u64) < limit {
        let n = handle.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let room = (limit as usize).saturating_sub(out.len());
        let take = n.min(room);
        out.extend_from_slice(&buf[..take]);
        if take < n {
            break;
        }
    }
    Ok(out)
}

fn detect_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']) {
        return Some(ImageFormat::Png);
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(ImageFormat::Jpeg);
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some(ImageFormat::Gif);
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some(ImageFormat::Webp);
    }
    None
}

fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    match detect_format(bytes)? {
        ImageFormat::Png => png_dims(bytes),
        ImageFormat::Jpeg => jpeg_dims(bytes),
        ImageFormat::Gif => gif_dims(bytes),
        ImageFormat::Webp => webp_dims(bytes),
    }
}

fn png_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    // Signature (8) + IHDR length (4) + "IHDR" (4) + width/height (8).
    if bytes.len() < 24 {
        return None;
    }
    if &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

fn jpeg_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i + 9 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        // Skip fill 0xFF bytes.
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        // Standalone markers without length.
        if marker == 0xD8 || marker == 0xD9 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if i + 1 >= bytes.len() {
            break;
        }
        let len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if len < 2 || i + len > bytes.len() {
            break;
        }
        // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && len >= 7 {
            let height = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
            let width = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            return Some((width, height));
        }
        i += len;
    }
    None
}

fn gif_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 10 {
        return None;
    }
    let width = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    let height = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    Some((width, height))
}

fn webp_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    // VP8X extended: bytes 24..27 width-1 (24-bit LE), 27..30 height-1.
    if bytes.len() >= 30 && &bytes[12..16] == b"VP8X" {
        let w = 1 + u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]);
        let h = 1 + u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]);
        return Some((w, h));
    }
    // VP8 lossy bitstream: sync code then 14-bit width/height.
    if bytes.len() >= 30 && &bytes[12..16] == b"VP8 " {
        // frame tag (3) + start code 0x9d012a (3) at offset 23 typically after chunk header.
        let start = 20usize;
        if bytes.len() >= start + 10
            && bytes[start + 3] == 0x9d
            && bytes[start + 4] == 0x01
            && bytes[start + 5] == 0x2a
        {
            let w = u16::from_le_bytes([bytes[start + 6], bytes[start + 7]]) as u32 & 0x3FFF;
            let h = u16::from_le_bytes([bytes[start + 8], bytes[start + 9]]) as u32 & 0x3FFF;
            return Some((w, h));
        }
    }
    None
}
