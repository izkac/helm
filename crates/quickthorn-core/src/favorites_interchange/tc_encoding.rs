use super::total_commander::{insert_value, DirMenu};
use super::{check_line_bounds, MAX_SOURCE_LINE_BYTES};
use quickthorn_api::{FavoritesImportBound, FavoritesImportOptionField, FavoritesInterchangeError};
use std::collections::BTreeMap;

enum Encoding {
    Auto,
    Utf8,
    Utf16Le,
    Windows1252,
    Windows(Option<u32>),
}

/// Validate before options can appear in a pending observation or typed error.
pub(crate) fn canonical_encoding(value: &str) -> Result<String, FavoritesInterchangeError> {
    let invalid = || FavoritesInterchangeError::InvalidOptions {
        field: FavoritesImportOptionField::Encoding,
    };
    if value.len() > 32 {
        return Err(invalid());
    }
    match value {
        "auto" | "utf-8" | "utf-16le" | "windows-1252" => Ok(value.into()),
        value if value.starts_with("codepage:") => {
            let number = &value[9..];
            if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            let page = number.parse::<u32>().map_err(|_| invalid())?;
            let canonical = format!("codepage:{page}");
            quickthorn_platform::legacy_text::decode_windows_ansi(&[], Some(page))
                .map_err(|_| encoding_error(&canonical))?;
            Ok(canonical)
        }
        _ => Err(invalid()),
    }
}

pub(super) fn decode_menu(
    bytes: &[u8],
    encoding: &str,
) -> Result<DirMenu, FavoritesInterchangeError> {
    let selected = match encoding {
        "auto" => Encoding::Auto,
        "utf-8" => Encoding::Utf8,
        "utf-16le" => Encoding::Utf16Le,
        "windows-1252" => Encoding::Windows1252,
        value if value.starts_with("codepage:") => {
            let page = value
                .get(9..)
                .and_then(|number| number.parse::<u32>().ok())
                .ok_or(FavoritesInterchangeError::InvalidOptions {
                    field: FavoritesImportOptionField::Encoding,
                })?;
            quickthorn_platform::legacy_text::decode_windows_ansi(&[], Some(page))
                .map_err(|_| encoding_error(encoding))?;
            Encoding::Windows(Some(page))
        }
        _ => {
            return Err(FavoritesInterchangeError::InvalidOptions {
                field: FavoritesImportOptionField::Encoding,
            })
        }
    };
    if let Some(bytes) = bytes.strip_prefix(&[0xff, 0xfe]) {
        return decode_utf16(bytes);
    }
    if bytes.starts_with(&[0xfe, 0xff]) {
        return Err(encoding_error("utf-16be"));
    }
    if let Some(bytes) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return decode_bytes(bytes, Encoding::Utf8);
    }
    match selected {
        Encoding::Utf16Le => decode_utf16(bytes),
        Encoding::Auto if std::str::from_utf8(bytes).is_ok() => decode_bytes(bytes, Encoding::Utf8),
        Encoding::Auto => {
            quickthorn_platform::legacy_text::decode_windows_ansi(&[], None)
                .map_err(|_| encoding_error("auto"))?;
            decode_bytes(bytes, Encoding::Windows(None))
        }
        selected => decode_bytes(bytes, selected),
    }
}

fn new_menu() -> DirMenu {
    DirMenu {
        records: BTreeMap::new(),
        redirect: None,
    }
}

fn decode_bytes(bytes: &[u8], encoding: Encoding) -> Result<DirMenu, FavoritesInterchangeError> {
    check_line_bounds(bytes)?;
    let mut menu = new_menu();
    let mut in_section = false;
    for line in bytes.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let trimmed = trim_ascii(line);
        if trimmed.first() == Some(&b'[') {
            in_section = trimmed.eq_ignore_ascii_case(b"[DirMenu]");
            continue;
        }
        if !in_section {
            continue;
        }
        let Some(equal) = line.iter().position(|byte| *byte == b'=') else {
            continue;
        };
        let Ok(key) = std::str::from_utf8(trim_ascii(&line[..equal])) else {
            continue;
        };
        let value = decode_value(&line[equal + 1..], &encoding);
        if value
            .as_ref()
            .is_ok_and(|value| value.len() > MAX_SOURCE_LINE_BYTES)
        {
            return Err(line_error());
        }
        insert_value(&mut menu, key, value);
    }
    Ok(menu)
}

fn decode_value(bytes: &[u8], encoding: &Encoding) -> Result<String, ()> {
    if let Some(bytes) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| ());
    }
    match encoding {
        Encoding::Utf8 => std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| ()),
        Encoding::Windows1252 => Ok(bytes
            .iter()
            .map(|byte| {
                if *byte < 128 {
                    char::from(*byte)
                } else {
                    WINDOWS_1252_HIGH[usize::from(*byte) - 128]
                }
            })
            .collect()),
        Encoding::Windows(page) => {
            quickthorn_platform::legacy_text::decode_windows_ansi(bytes, *page).map_err(|_| ())
        }
        Encoding::Auto | Encoding::Utf16Le => Err(()),
    }
}

fn decode_utf16(bytes: &[u8]) -> Result<DirMenu, FavoritesInterchangeError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(encoding_error("utf-16le"));
    }
    // Check source bytes before allocating code units or decoded UTF-8 strings.
    let mut line_start = 0;
    for line_end in bytes
        .as_chunks()
        .0
        .iter()
        .enumerate()
        .filter_map(|(index, pair)| (*pair == [b'\n', 0]).then_some(index * 2))
        .chain(std::iter::once(bytes.len()))
    {
        let line = &bytes[line_start..line_end];
        let line = line.strip_suffix(&[b'\r', 0]).unwrap_or(line);
        if line.len() > MAX_SOURCE_LINE_BYTES {
            return Err(line_error());
        }
        line_start = line_end + 2;
    }
    let units = bytes
        .as_chunks()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect::<Vec<_>>();
    let mut menu = new_menu();
    let mut in_section = false;
    for line in units.split(|unit| *unit == u16::from(b'\n')) {
        let line = line.strip_suffix(&[u16::from(b'\r')]).unwrap_or(line);
        if let Ok(text) = String::from_utf16(line) {
            if text.len() > MAX_SOURCE_LINE_BYTES {
                return Err(line_error());
            }
            if text.trim_start().starts_with('[') {
                in_section = text.trim().eq_ignore_ascii_case("[DirMenu]");
                continue;
            }
        }
        if !in_section {
            continue;
        }
        let Some(equal) = line.iter().position(|unit| *unit == u16::from(b'=')) else {
            continue;
        };
        let Ok(key) = String::from_utf16(&line[..equal]) else {
            continue;
        };
        insert_value(
            &mut menu,
            key.trim(),
            String::from_utf16(&line[equal + 1..]).map_err(|_| ()),
        );
    }
    Ok(menu)
}

fn trim_ascii(mut bytes: &[u8]) -> &[u8] {
    while bytes.first().is_some_and(u8::is_ascii_whitespace) {
        bytes = &bytes[1..];
    }
    while bytes.last().is_some_and(u8::is_ascii_whitespace) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}
fn encoding_error(encoding: &str) -> FavoritesInterchangeError {
    FavoritesInterchangeError::Encoding {
        encoding: encoding.into(),
    }
}
fn line_error() -> FavoritesInterchangeError {
    FavoritesInterchangeError::LimitExceeded {
        bound: FavoritesImportBound::LineBytes,
        limit: MAX_SOURCE_LINE_BYTES as u64,
    }
}

// Undefined CP1252 positions retain their C1 scalar, as Windows does; no replacement insertion.
const WINDOWS_1252_HIGH: [char; 128] = [
    '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}', '\u{8f}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}', '\u{178}',
    '\u{a0}', '\u{a1}', '\u{a2}', '\u{a3}', '\u{a4}', '\u{a5}', '\u{a6}', '\u{a7}', '\u{a8}',
    '\u{a9}', '\u{aa}', '\u{ab}', '\u{ac}', '\u{ad}', '\u{ae}', '\u{af}', '\u{b0}', '\u{b1}',
    '\u{b2}', '\u{b3}', '\u{b4}', '\u{b5}', '\u{b6}', '\u{b7}', '\u{b8}', '\u{b9}', '\u{ba}',
    '\u{bb}', '\u{bc}', '\u{bd}', '\u{be}', '\u{bf}', '\u{c0}', '\u{c1}', '\u{c2}', '\u{c3}',
    '\u{c4}', '\u{c5}', '\u{c6}', '\u{c7}', '\u{c8}', '\u{c9}', '\u{ca}', '\u{cb}', '\u{cc}',
    '\u{cd}', '\u{ce}', '\u{cf}', '\u{d0}', '\u{d1}', '\u{d2}', '\u{d3}', '\u{d4}', '\u{d5}',
    '\u{d6}', '\u{d7}', '\u{d8}', '\u{d9}', '\u{da}', '\u{db}', '\u{dc}', '\u{dd}', '\u{de}',
    '\u{df}', '\u{e0}', '\u{e1}', '\u{e2}', '\u{e3}', '\u{e4}', '\u{e5}', '\u{e6}', '\u{e7}',
    '\u{e8}', '\u{e9}', '\u{ea}', '\u{eb}', '\u{ec}', '\u{ed}', '\u{ee}', '\u{ef}', '\u{f0}',
    '\u{f1}', '\u{f2}', '\u{f3}', '\u{f4}', '\u{f5}', '\u{f6}', '\u{f7}', '\u{f8}', '\u{f9}',
    '\u{fa}', '\u{fb}', '\u{fc}', '\u{fd}', '\u{fe}', '\u{ff}',
];
