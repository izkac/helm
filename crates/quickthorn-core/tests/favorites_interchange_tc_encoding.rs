//! Real producer captures and generated malformed values exercise strict TC decoding.
use quickthorn_api::{
    FavoritesImportBound, FavoritesImportOptions, FavoritesImportStatus,
    FavoritesImportUnsupportedReason, FavoritesInterchangeError,
};
use quickthorn_core::favorites_interchange::{
    parse_total_commander, ImportTarget, MAX_SOURCE_LINE_BYTES,
};

fn options(encoding: &str) -> FavoritesImportOptions {
    FavoritesImportOptions {
        encoding: encoding.into(),
        ..Default::default()
    }
}

fn utf16_source(text: &str, bom: bool) -> Vec<u8> {
    let mut bytes = if bom { vec![0xff, 0xfe] } else { Vec::new() };
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

// Group-2 review: source bytes and decoded UTF-8 bytes have independent limits.
fn assert_utf16_source_line_boundary(
    encoding: &str,
    bom: bool,
) -> Result<(), FavoritesInterchangeError> {
    let line = format!(
        "menu1={}",
        "x".repeat(MAX_SOURCE_LINE_BYTES / 2 - "menu1=".len())
    );
    assert_eq!(line.encode_utf16().count() * 2, MAX_SOURCE_LINE_BYTES);
    let exact = format!("[DirMenu]\r\n{line}\r\ncmd1=cd C:/safe\r\n");
    let parsed = parse_total_commander(&utf16_source(&exact, bom), &options(encoding))?;
    assert_eq!(parsed.entries.len(), 1);
    assert!(
        matches!(&parsed.entries[0].primary, Some(ImportTarget::Text(text)) if text.as_str() == "C:/safe")
    );

    let oversized = format!("[DirMenu]\r\n{line}x\r\ncmd1=cd C:/safe\r\n");
    assert_eq!(
        parse_total_commander(&utf16_source(&oversized, bom), &options(encoding)),
        Err(FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::LineBytes,
            limit: MAX_SOURCE_LINE_BYTES as u64,
        }),
        "the next UTF-16 code unit exceeds the source line bound"
    );
    Ok(())
}

fn assert_utf16_later_line_refuses_partial_results(encoding: &str, bom: bool) {
    let later = "x".repeat(MAX_SOURCE_LINE_BYTES / 2 + 1);
    let text = format!("[DirMenu]\nmenu1=Kept\ncmd1=cd C:/safe\n[Other]\n{later}");
    assert_eq!(
        parse_total_commander(&utf16_source(&text, bom), &options(encoding)),
        Err(FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::LineBytes,
            limit: MAX_SOURCE_LINE_BYTES as u64,
        }),
        "a later oversized unrelated line refuses the complete source"
    );
}

#[test]
fn utf16_bom_auto_source_line_accepts_exact_bound_and_refuses_next_code_unit() {
    assert_utf16_source_line_boundary("auto", true).expect("exact bound is accepted");
}

#[test]
fn explicit_utf16le_source_line_accepts_exact_bound_and_refuses_next_code_unit() {
    assert_utf16_source_line_boundary("utf-16le", false).expect("exact bound is accepted");
}

#[test]
fn utf16_bom_auto_later_oversized_line_refuses_partial_results() {
    assert_utf16_later_line_refuses_partial_results("auto", true);
}

#[test]
fn explicit_utf16le_later_oversized_line_refuses_partial_results() {
    assert_utf16_later_line_refuses_partial_results("utf-16le", false);
}

#[test]
fn captured_tc10_utf16_and_tc11_per_value_utf8_preserve_the_same_title_and_pair() {
    for (bytes, encoding) in [
        (
            include_bytes!("fixtures/favorites-interchange/tc-10.52-utf16le.ini").as_slice(),
            "auto",
        ),
        (
            include_bytes!("fixtures/favorites-interchange/tc-11.03-ansi-value-utf8.ini")
                .as_slice(),
            "windows-1252",
        ),
    ] {
        let parsed = parse_total_commander(bytes, &options(encoding)).expect("captured TC file");
        let entry = &parsed.entries[0];
        assert_eq!(entry.label, "3 日本語 Кириллица ĂĽ");
        assert_eq!(entry.accelerators, ['3']);
        assert!(
            matches!(&entry.primary, Some(ImportTarget::Text(text)) if text.as_str() == r"C:\Windows")
        );
        assert!(
            matches!(&entry.secondary, Some(ImportTarget::Text(text)) if text.as_str() == r"C:\Windows\System32")
        );
        assert!(!format!("{parsed:?}").contains('\u{fffd}'));
    }
}

#[test]
fn utf8_bom_is_authoritative_and_explicit_utf16le_needs_no_bom() {
    let text = "[DirMenu]\nmenu1=日本語\ncmd1=cd C:\\日本語\n";
    let mut utf8 = vec![0xef, 0xbb, 0xbf];
    utf8.extend_from_slice(text.as_bytes());
    let parsed = parse_total_commander(&utf8, &options("windows-1252")).expect("UTF-8 BOM wins");
    assert_eq!(parsed.entries[0].label, "日本語");
    let utf16 = text
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let parsed = parse_total_commander(&utf16, &options("utf-16le")).expect("explicit UTF-16LE");
    assert_eq!(parsed.entries[0].label, "日本語");
}

#[test]
fn windows_1252_and_per_value_utf8_can_share_a_file() {
    let mut bytes = b"[DirMenu]\nmenu1=".to_vec();
    bytes.extend([0x80, 0xe4, 0xfc]);
    bytes.extend(b"\ncmd1=cd C:\\one\nmenu2=");
    bytes.extend([0xef, 0xbb, 0xbf]);
    bytes.extend("日本語 Кириллица ĂĽ".as_bytes());
    bytes.extend(b"\ncmd2=cd C:\\two\n");
    let parsed = parse_total_commander(&bytes, &options("windows-1252")).expect("mixed encodings");
    assert_eq!(
        parsed
            .entries
            .iter()
            .map(|entry| entry.label.as_str())
            .collect::<Vec<_>>(),
        ["€äü", "日本語 Кириллица ĂĽ"]
    );
    assert!(!format!("{parsed:?}").contains('\u{fffd}'));
}

#[test]
fn malformed_signed_utf8_value_is_unsupported_without_poisoning_other_entries() {
    let mut bytes = b"[DirMenu]\nmenu1=".to_vec();
    bytes.extend([0xef, 0xbb, 0xbf, 0xff]);
    bytes.extend(b"\ncmd1=cd C:\\one\nmenu2=Valid\ncmd2=cd C:\\two\n");
    let parsed =
        parse_total_commander(&bytes, &options("windows-1252")).expect("per-entry failure");
    assert_eq!(
        parsed.entries[0].status,
        Some(FavoritesImportStatus::Unsupported)
    );
    assert_eq!(
        parsed.entries[0].reason,
        Some(FavoritesImportUnsupportedReason::Encoding)
    );
    assert!(parsed.entries[0].primary.is_none());
    assert_eq!(parsed.entries[1].label, "Valid");
    assert!(parsed.entries[1].primary.is_some());
    assert!(!format!("{parsed:?}").contains('\u{fffd}'));
}

#[test]
fn malformed_utf16_value_does_not_insert_a_replacement_character() {
    let mut units = "[DirMenu]\nmenu1=".encode_utf16().collect::<Vec<_>>();
    units.push(0xd800);
    units.extend("\ncmd1=cd C:\\one\nmenu2=Valid\ncmd2=cd C:\\two\n".encode_utf16());
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(units.into_iter().flat_map(u16::to_le_bytes));
    let parsed =
        parse_total_commander(&bytes, &options("auto")).expect("bounded per-entry decode refusal");
    assert_eq!(
        parsed.entries[0].reason,
        Some(FavoritesImportUnsupportedReason::Encoding)
    );
    assert_eq!(parsed.entries[1].label, "Valid");
    assert!(!format!("{parsed:?}").contains('\u{fffd}'));
}

#[cfg(windows)]
#[test]
fn explicit_windows_codepage_decodes_cyrillic_strictly() {
    let mut bytes = b"[DirMenu]\nmenu1=".to_vec();
    bytes.extend([0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2]);
    bytes.extend(b"\ncmd1=cd C:\\work\n");
    let parsed =
        parse_total_commander(&bytes, &options("codepage:1251")).expect("Windows conversion");
    assert_eq!(parsed.entries[0].label, "Привет");
}

#[cfg(not(windows))]
#[test]
fn automatic_ambiguous_legacy_bytes_require_an_explicit_encoding() {
    let bytes = b"[DirMenu]\nmenu1=\xe4\ncmd1=cd /work\n";
    assert!(matches!(
        parse_total_commander(bytes, &options("auto")),
        Err(quickthorn_api::FavoritesInterchangeError::Encoding { .. })
    ));
}
