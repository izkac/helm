//! Bounded, navigation-only favorites interchange. No target/provider I/O.
mod classification;
pub use classification::{
    classify_favorites_source, validate_import_variables, ClassifiedFavoriteCandidate,
    ClassifiedFavoritesSource, ImportPlatform,
};
mod double_commander;
pub use double_commander::parse_double_commander;
mod export;
pub use export::export_favorites;
pub(crate) use export::export_with_connections;
mod gtk;
pub use gtk::parse_gtk_bookmarks;
mod quickthorn;
pub use quickthorn::parse_quickthorn_favorites;
mod menu;
mod quick_access;
pub use quick_access::probe_explorer_source;
pub(crate) use quick_access::probe_explorer_source_with_digest;
mod tc_encoding;
pub(crate) use tc_encoding::canonical_encoding as canonical_import_encoding;
mod templates;
mod total_commander;
mod unc;
use menu::MenuBuilder;
pub use menu::{
    ImportConnectionDescriptor, ImportTarget, ParsedFavoriteEntry, ParsedFavoritesSource,
};
use std::fs::File;
use std::io::Read;
use std::path::Path;
pub use total_commander::parse_total_commander;

use quickthorn_api::{
    FavoritesImportBound, FavoritesImportNote, FavoritesImportNoteKind, FavoritesImportSource,
    FavoritesInterchangeError, FavoritesInterchangeOperation,
};

pub const MAX_FOREIGN_SOURCE_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_QUICKTHORN_SOURCE_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_SOURCE_LINE_BYTES: usize = 64 * 1024;
pub const MAX_SOURCE_LABEL_BYTES: usize = 256;

pub fn read_source(
    mut reader: impl Read,
    source: FavoritesImportSource,
) -> Result<Vec<u8>, FavoritesInterchangeError> {
    let limit = if source == FavoritesImportSource::Quickthorn {
        MAX_QUICKTHORN_SOURCE_BYTES
    } else {
        MAX_FOREIGN_SOURCE_BYTES
    };
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FavoritesInterchangeError::Io {
            operation: FavoritesInterchangeOperation::ReadSource,
        })?;
    if bytes.len() as u64 > limit {
        return Err(FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::SourceBytes,
            limit,
        });
    }
    Ok(bytes)
}

pub fn read_source_file(
    path: &Path,
    source: FavoritesImportSource,
) -> Result<Vec<u8>, FavoritesInterchangeError> {
    let file = File::open(path).map_err(|_| FavoritesInterchangeError::Io {
        operation: FavoritesInterchangeOperation::ReadSource,
    })?;
    read_source(file, source)
}

pub fn check_line_bounds(bytes: &[u8]) -> Result<(), FavoritesInterchangeError> {
    for line in bytes.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.len() > MAX_SOURCE_LINE_BYTES {
            return Err(FavoritesInterchangeError::LimitExceeded {
                bound: FavoritesImportBound::LineBytes,
                limit: MAX_SOURCE_LINE_BYTES as u64,
            });
        }
    }
    Ok(())
}

/// Contains only redacted text; the original credential-bearing value is dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeImportText {
    text: String,
    had_credentials: bool,
}

impl SafeImportText {
    pub fn new(value: &str) -> Self {
        let had_credentials = contains_credentials(value);
        let text = if had_credentials {
            "[credentials removed]".into()
        } else {
            value.into()
        };
        Self {
            text,
            had_credentials,
        }
    }
    pub fn as_str(&self) -> &str {
        &self.text
    }
    pub fn had_credentials(&self) -> bool {
        self.had_credentials
    }
    pub fn into_string(self) -> String {
        self.text
    }
}

/// Also recognizes URI fragments embedded in a label/report, and UNC-like text.
fn contains_credentials(value: &str) -> bool {
    // Keep original word boundaries while allowing encoded whitespace inside
    // userinfo. This decoding is only a secret screen, never a path decoder.
    for token in value.split(|c: char| c.is_whitespace() && !c.is_control()) {
        if authority_has_credentials(token) || uri_suffix_has_credentials(token) {
            return true;
        }
        if !token.contains('%') && !token.chars().any(|c| c.is_control() || is_bidi(c)) {
            continue;
        }
        let stripped = decode_credential_text(token);
        if authority_has_credentials(&stripped) {
            return true;
        }
    }
    false
}

/// Tolerant, single-pass decoding is only for privacy screening, never destinations.
fn decode_credential_text(value: &str) -> String {
    let mut decoded = Vec::with_capacity(value.len());
    let mut remaining = value.as_bytes();
    while let Some((&byte, rest)) = remaining.split_first() {
        if byte == b'%' {
            let digit = |byte: &u8| (*byte as char).to_digit(16);
            if let (Some(high), Some(low)) =
                (rest.first().and_then(digit), rest.get(1).and_then(digit))
            {
                decoded.push((high * 16 + low) as u8);
                remaining = &rest[2..];
                continue;
            }
        }
        // A malformed escape must not hide a separate credential URI.
        decoded.push(byte);
        remaining = rest;
    }
    String::from_utf8_lossy(&decoded)
        .chars()
        .filter(|c| !c.is_control() && !is_bidi(*c))
        .collect()
}

fn uri_suffix_has_credentials(value: &str) -> bool {
    // RFC 3986 component boundaries precede percent decoding. An encoded '?' or
    // '#' in a filename cannot introduce a query or fragment here.
    let Some((prefix, suffix)) = value.split_once(['?', '#']) else {
        return false;
    };
    let prefix = decode_credential_text(prefix);
    let mut previous = 0;
    let mut uri = false;
    for (position, _) in prefix.match_indices(':') {
        let scheme = prefix[previous..position]
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '+' | '-' | '.'))
            .next()
            .unwrap_or_default();
        let before = prefix[..position - scheme.len()].chars().next_back();
        // A single letter is a native drive, and a scheme cannot start inside
        // an ordinary native path component. Allow URI text inside prose wrappers.
        if scheme.len() > 1
            && before.is_none_or(|c| matches!(c, '\'' | '"' | '(' | '[' | '<' | '='))
            && scheme
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
        {
            uri = true;
            break;
        }
        previous = position + 1;
    }
    if !uri {
        return false;
    }
    decode_credential_text(suffix)
        .split(['&', ';', '#', '?'])
        .filter_map(|field| field.split_once('='))
        .any(|(key, _)| credential_key(key))
}

pub(super) fn credential_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().replace(['_', '-'], "").as_str(),
        "password"
            | "passwd"
            | "passphrase"
            | "secret"
            | "token"
            | "accesstoken"
            | "refreshtoken"
            | "credentials"
            | "privatekey"
            | "apikey"
    )
}

pub(super) fn sensitive_environment_name(name: &str) -> bool {
    if credential_key(name) {
        return true;
    }
    let mut previous_api = false;
    for part in name.split(['_', '-']) {
        if credential_key(part) || (previous_api && part.eq_ignore_ascii_case("key")) {
            return true;
        }
        previous_api = part.eq_ignore_ascii_case("api");
    }
    false
}

fn authority_has_credentials(value: &str) -> bool {
    for marker in ["//", "\\\\"] {
        for (position, _) in value.match_indices(marker) {
            let rest = &value[position + marker.len()..];
            let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
            let authority = &rest[..end];
            let folded = authority.to_ascii_lowercase();
            if let Some(end) = authority.rfind('@').or_else(|| folded.rfind("%40")) {
                let userinfo = &authority[..end];
                if userinfo.contains(':') || userinfo.to_ascii_lowercase().contains("%3a") {
                    return true;
                }
            }
        }
    }
    false
}

fn is_bidi(character: char) -> bool {
    matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn clean(value: &str, controls: &mut usize, bidi: &mut usize) -> String {
    let cleaned: String = value
        .chars()
        .filter(|character| {
            if character.is_control() {
                *controls += 1;
                false
            } else if is_bidi(*character) {
                *bidi += 1;
                false
            } else {
                true
            }
        })
        .collect();
    SafeImportText::new(&cleaned).into_string()
}

fn shorten_left(value: &str, limit: usize) -> String {
    if value.len() <= limit {
        return value.into();
    }
    let room = limit.saturating_sub('…'.len_utf8());
    let mut start = value.len().saturating_sub(room);
    while !value.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &value[start..])
}

/// Remove controls/bidi, sanitize every fallback/prefix, and keep the own label.
pub fn sanitize_label(
    value: &str,
    fallback: &str,
    prefixes: &[String],
) -> (String, Vec<FavoritesImportNote>) {
    let mut controls = 0;
    let mut bidi = 0;
    let mut notes = Vec::new();
    let mut label = clean(value, &mut controls, &mut bidi);
    if label.trim().is_empty() {
        label = clean(fallback, &mut controls, &mut bidi);
        if label.trim().is_empty() {
            label = "Imported folder".into();
        }
        notes.push(note(FavoritesImportNoteKind::EmptyLabelFallback, None));
    }
    let mut shortened = label.len() > MAX_SOURCE_LABEL_BYTES;
    label = shorten_left(&label, MAX_SOURCE_LABEL_BYTES);
    let prefix = prefixes
        .iter()
        .map(|prefix| clean(prefix, &mut controls, &mut bidi))
        .filter(|prefix| !prefix.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" › ");
    if !prefix.is_empty() {
        notes.push(note(FavoritesImportNoteKind::FlattenedSubmenu, None));
        if prefix.len() + " › ".len() + label.len() <= MAX_SOURCE_LABEL_BYTES {
            label = format!("{prefix} › {label}");
        } else {
            shortened = true;
            let room = MAX_SOURCE_LABEL_BYTES.saturating_sub(label.len() + " › ".len());
            if room >= '…'.len_utf8() {
                label = format!("{} › {label}", shorten_left(&prefix, room));
            }
        }
    }
    if controls != 0 {
        notes.push(note(
            FavoritesImportNoteKind::ControlsRemoved,
            Some(controls.to_string()),
        ));
    }
    if bidi != 0 {
        notes.push(note(
            FavoritesImportNoteKind::BidiRemoved,
            Some(bidi.to_string()),
        ));
    }
    if shortened {
        notes.push(note(FavoritesImportNoteKind::LabelShortened, None));
    }
    (label, notes)
}

pub(crate) fn note(kind: FavoritesImportNoteKind, detail: Option<String>) -> FavoritesImportNote {
    FavoritesImportNote { kind, detail }
}
