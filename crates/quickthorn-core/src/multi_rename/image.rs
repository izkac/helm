//! Read only a bounded prefix. The parser sees an in-memory cursor and cannot
//! reopen the file or seek beyond the bytes that the worker collected.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};

use exif::{Exif, In, Reader, Tag, Value};
use quickthorn_vfs::{ReadHandle, VPath, VfsProvider};

use crate::LocalDate;

const HEADER_LIMIT: usize = 256 * 1024;
const READ_CHUNK: usize = 8 * 1024;

#[derive(Default)]
pub(crate) struct ImageMetadata {
    pub(crate) date: Option<LocalDate>,
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
    pub(crate) camera: Option<String>,
}

impl ImageMetadata {
    pub(crate) fn read(provider: &dyn VfsProvider, path: &VPath, cancelled: &AtomicBool) -> Self {
        if cancelled.load(Ordering::Relaxed) || provider.is_online_only(path) {
            return Self::default();
        }
        let Ok(mut file) = provider.read(path) else {
            return Self::default();
        };
        let Some(header) = read_header(&mut file, cancelled) else {
            return Self::default();
        };
        Self::parse(&header)
    }

    fn parse(header: &[u8]) -> Self {
        let mut metadata = Self::default();
        if let Some((width, height)) = png_size(header).or_else(|| jpeg_size(header)) {
            metadata.width = Some(width);
            metadata.height = Some(height);
        }
        let Ok(exif) = Reader::new().read_from_container(&mut Cursor::new(header)) else {
            return metadata;
        };
        metadata.date = [Tag::DateTimeOriginal, Tag::DateTimeDigitized, Tag::DateTime]
            .into_iter()
            .find_map(|tag| {
                let date = exif::DateTime::from_ascii(ascii(&exif, tag)?).ok()?;
                LocalDate::new(date.year, date.month, date.day).ok()
            });
        metadata.width =
            dimensions(&exif, Tag::PixelXDimension, Tag::ImageWidth).or(metadata.width);
        metadata.height =
            dimensions(&exif, Tag::PixelYDimension, Tag::ImageLength).or(metadata.height);
        metadata.camera = ascii(&exif, Tag::Model)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .map(str::trim)
            .filter(|model| !model.is_empty() && model.len() <= 255)
            .map(str::to_owned);
        metadata
    }
}

fn read_header(file: &mut ReadHandle, cancelled: &AtomicBool) -> Option<Vec<u8>> {
    let mut buffer = [0; READ_CHUNK];
    let mut header = Vec::new();
    while header.len() < HEADER_LIMIT {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let wanted = (HEADER_LIMIT - header.len()).min(buffer.len());
        let bytes = file.read(&mut buffer[..wanted]).ok()?;
        if bytes == 0 {
            break;
        }
        header.extend_from_slice(buffer.get(..bytes)?);
        if header.len() >= 12 && !looks_like_image(&header) {
            return None;
        }
    }
    (!cancelled.load(Ordering::Relaxed)).then_some(header)
}

fn looks_like_image(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xff, 0xd8])
        || bytes.starts_with(b"II*\0")
        || bytes.starts_with(b"MM\0*")
        || bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.get(4..8) == Some(b"ftyp")
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"))
}

fn ascii(exif: &Exif, tag: Tag) -> Option<&[u8]> {
    let Value::Ascii(values) = &exif.get_field(tag, In::PRIMARY)?.value else {
        return None;
    };
    values.first().map(Vec::as_slice)
}

fn dimensions(exif: &Exif, preferred: Tag, fallback: Tag) -> Option<u32> {
    [preferred, fallback].into_iter().find_map(|tag| {
        exif.get_field(tag, In::PRIMARY)?
            .value
            .get_uint(0)
            .filter(|size| *size > 0)
    })
}

fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let header = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")?;
    let width = u32::from_be_bytes(header.get(..4)?.try_into().ok()?);
    let height = u32::from_be_bytes(header.get(4..8)?.try_into().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut bytes = bytes.strip_prefix(&[0xff, 0xd8])?;
    while let Some(marker) = bytes.strip_prefix(&[0xff]) {
        let (&kind, rest) = marker.split_first()?;
        match kind {
            0xff => bytes = marker,
            0xda | 0xd9 => break,
            0x01 | 0xd0..=0xd7 => bytes = rest,
            _ => {
                let length = usize::from(u16::from_be_bytes(rest.get(..2)?.try_into().ok()?));
                let segment = rest.get(2..length)?;
                if matches!(kind, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
                    let height = u16::from_be_bytes(segment.get(1..3)?.try_into().ok()?);
                    let width = u16::from_be_bytes(segment.get(3..5)?.try_into().ok()?);
                    return (width > 0 && height > 0)
                        .then_some((u32::from(width), u32::from(height)));
                }
                bytes = rest.get(length..)?;
            }
        }
    }
    None
}
