//! F9/2.1 generated inputs prove byte bounds and safe label preparation.
use std::io::{self, Read};

use quickthorn_api::{
    FavoritesImportBound, FavoritesImportNoteKind, FavoritesImportSource, FavoritesInterchangeError,
};
use quickthorn_core::favorites_interchange::{
    check_line_bounds, read_source, sanitize_label, SafeImportText,
};

struct CountedInput {
    remaining: usize,
    read: usize,
}
impl Read for CountedInput {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let count = output.len().min(self.remaining);
        output[..count].fill(b'x');
        self.remaining -= count;
        self.read += count;
        Ok(count)
    }
}

#[test]
fn source_caps_refuse_with_typed_errors_after_at_most_cap_plus_one() {
    for (source, cap) in [
        (FavoritesImportSource::TotalCommander, 8 * 1024 * 1024),
        (FavoritesImportSource::Quickthorn, 16 * 1024 * 1024),
    ] {
        let mut input = CountedInput {
            remaining: cap + 23,
            read: 0,
        };
        let result = read_source(&mut input, source);
        assert_eq!(
            input.read,
            cap + 1,
            "the reader must not consume the whole hostile source"
        );
        assert_eq!(
            result.expect_err("oversized source refused"),
            FavoritesInterchangeError::LimitExceeded {
                bound: FavoritesImportBound::SourceBytes,
                limit: cap as u64
            }
        );
        let mut exact = CountedInput {
            remaining: cap,
            read: 0,
        };
        assert_eq!(
            read_source(&mut exact, source)
                .expect("exact bound allowed")
                .len(),
            cap
        );
    }
}

#[test]
fn line_cap_accepts_exactly_64_kib_and_refuses_one_byte_more() {
    let cap = 64 * 1024;
    check_line_bounds(&vec![b'x'; cap]).expect("exact line bound");
    let mut separate = vec![b'x'; cap];
    separate.push(b'\n');
    separate.extend(vec![b'y'; cap]);
    check_line_bounds(&separate).expect("bound is per line");
    assert_eq!(
        check_line_bounds(&vec![b'x'; cap + 1]).expect_err("long line refused"),
        FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::LineBytes,
            limit: cap as u64
        }
    );
}

#[test]
fn sanitizing_controls_and_bidi_records_both_kinds() {
    let (label, notes) = sanitize_label("Wo\0rk\u{202e}\u{2066}", "Fallback", &[]);
    assert_eq!(label, "Work");
    assert!(notes
        .iter()
        .any(|note| note.kind == FavoritesImportNoteKind::ControlsRemoved));
    assert!(notes
        .iter()
        .any(|note| note.kind == FavoritesImportNoteKind::BidiRemoved));
}

#[test]
fn empty_labels_use_a_sanitized_fallback() {
    let (label, notes) = sanitize_label("\0\u{202e}", "Fall\0back", &[]);
    assert_eq!(label, "Fallback");
    assert!(notes
        .iter()
        .any(|note| note.kind == FavoritesImportNoteKind::EmptyLabelFallback));
}

#[test]
fn long_unicode_prefixes_shorten_from_the_left_and_keep_the_entry_label() {
    let own = "Own folder";
    let (label, notes) = sanitize_label(own, "Fallback", &["界".repeat(150), "Inner".into()]);
    assert!(label.len() <= 256);
    assert!(label.starts_with('…'));
    assert!(label.ends_with(own));
    assert!(notes
        .iter()
        .any(|note| note.kind == FavoritesImportNoteKind::LabelShortened));
    let (long, _) = sanitize_label(&"界".repeat(150), "Fallback", &[]);
    assert!(long.len() <= 256 && long.starts_with('…'));
}

#[test]
fn credential_flags_survive_redaction_in_targets_labels_fallbacks_and_prefixes() {
    let uri = "ftp://user:do-not-leak@host/folder";
    let target = SafeImportText::new(uri);
    assert!(target.had_credentials());
    assert!(!target.as_str().contains("do-not-leak"));
    assert!(!format!("{target:?}").contains("do-not-leak"));
    for (label, fallback, prefixes) in [
        (uri, "Fallback", vec![]),
        ("", uri, vec![]),
        ("Safe", "Fallback", vec![uri.into()]),
    ] {
        let result = sanitize_label(label, fallback, &prefixes);
        assert!(!format!("{result:?}").contains("do-not-leak"));
    }
    assert!(!SafeImportText::new("sftp://user@[::1]:22/path").had_credentials());
}

#[test]
fn removing_format_controls_cannot_reconstruct_a_visible_password() {
    let uri = "sftp://user:do-\tnot-leak@host/folder";
    assert!(SafeImportText::new(uri).had_credentials());
    let (label, _) = sanitize_label(uri, "Fallback", &[]);
    assert!(!label.contains("do-not-leak"));
}

#[test]
fn encoded_authority_credentials_are_redacted_even_beside_malformed_escapes() {
    for uri in [
        "sftp:%2f%2fuser%3Aneedle_password%40host/path",
        "sftp:%2f%2fuser%3Aneedle_password%20suffix%40host/path",
        "sftp:%2f%2fuser%3Aneedle_password%40host/%",
        "See %broken then sftp:%2f%2fuser%3Aneedle_password%40host/path",
        "sftp:/%00/user%3Aneedle_password%40host/path",
        "sftp:/%E2%80%AE/user%3Aneedle_password%40host/path",
    ] {
        let safe = SafeImportText::new(uri);
        assert!(safe.had_credentials(), "encoded authority must be screened");
        assert_eq!(safe.as_str(), "[credentials removed]");
        assert!(!format!("{safe:?}").contains("needle_password"));
        for (label, fallback, prefixes) in [
            (uri, "Fallback", vec![]),
            ("", uri, vec![]),
            ("Safe", "Fallback", vec![uri.into()]),
        ] {
            assert!(!format!("{:?}", sanitize_label(label, fallback, &prefixes))
                .contains("needle_password"));
        }
    }
}

#[test]
fn uri_query_and_fragment_credentials_are_dropped_before_labels_or_reports() {
    for uri in [
        "sftp://host/folder?password=needle_password",
        "sftp://host/folder#token=needle_password",
        "https://host/path?view=grid&%50ASS%77ORD%3Dneedle_password",
        "sftp://host/path#refresh%5Ftoken%3Dneedle_password",
        "sftp://host/path?bad=%GG%26ACCESS-TOKEN%3Dneedle_password",
        "sftp%3A%2F%2Fhost/path?pass%00word%3Dneedle_password",
        "sftp://host/path?pass\u{202e}word=needle_password",
        "file:/path?password=needle_password",
        "urn:service#token=needle_password",
    ] {
        let safe = SafeImportText::new(uri);
        assert!(
            safe.had_credentials(),
            "explicit credential suffix must be screened"
        );
        assert_eq!(safe.as_str(), "[credentials removed]");
        assert!(!format!("{safe:?}").contains("needle_password"));
        for (label, fallback, prefixes) in [
            (uri, "Fallback", vec![]),
            ("", uri, vec![]),
            ("Safe", "Fallback", vec![uri.into()]),
        ] {
            assert!(!format!("{:?}", sanitize_label(label, fallback, &prefixes))
                .contains("needle_password"));
        }
    }
}

#[test]
fn credential_screening_keeps_encoded_filename_boundaries_and_ordinary_text() {
    for value in [
        "file:///path/name%3Fpassword%3Dordinary",
        "file:///path/name%23token%3Dordinary",
        "file:/path/name%3Fpassword%3Dordinary",
        "file:///path/name%3Fpassword%3Dordinary?view=grid",
        "sftp://user@[::1]:22/path?sort=name#section",
        "https://host/path?tokenizer=ordinary&q=password",
        r"C:\path\name?password=ordinary",
        "C:/path/native:name@example.test?password=ordinary",
        "/path/name?password=ordinary",
        "/path/native:name@example.test?password=ordinary",
        "ordinary:name@example.test",
    ] {
        let safe = SafeImportText::new(value);
        assert!(
            !safe.had_credentials(),
            "only real URI suffixes can carry parameters"
        );
        assert_eq!(safe.as_str(), value);
    }
}
