//! F9/2.7: bounded random bytes and grammar-aware hostile input, without target I/O.
#![cfg(test)]

use std::collections::HashSet;

use proptest::prelude::*;
use quickthorn_api::{
    FavoritePathSegment, FavoriteTarget, FavoritesImportBound as Bound, FavoritesImportNote,
    FavoritesImportOptions, FavoritesImportSource as Source, FavoritesImportStatus as Status,
    FavoritesImportSyntaxProblem as Syntax, FavoritesImportUnsupportedReason as Reason,
    FavoritesInterchangeError as Error, FAVORITES_IMPORT_MAX_CANDIDATES,
};
use quickthorn_core::favorites_interchange::{
    parse_double_commander, parse_gtk_bookmarks, parse_quickthorn_favorites, parse_total_commander,
    ImportTarget, ParsedFavoritesSource, MAX_FOREIGN_SOURCE_BYTES, MAX_QUICKTHORN_SOURCE_BYTES,
    MAX_SOURCE_LABEL_BYTES, MAX_SOURCE_LINE_BYTES,
};

type Parsed = Result<ParsedFavoritesSource, Error>;

const SOURCES: [Source; 4] = [
    Source::TotalCommander,
    Source::DoubleCommander,
    Source::Gtk,
    Source::Quickthorn,
];

fn parse(source: Source, bytes: &[u8], encoding: &str) -> Parsed {
    match source {
        Source::TotalCommander => parse_total_commander(
            bytes,
            &FavoritesImportOptions {
                encoding: encoding.into(),
                ..Default::default()
            },
        ),
        Source::DoubleCommander => parse_double_commander(bytes),
        Source::Gtk => parse_gtk_bookmarks(bytes),
        Source::Quickthorn => parse_quickthorn_favorites(bytes),
        Source::Explorer => unreachable!("Explorer is not a byte parser"),
    }
}

fn label_is_safe(label: &str) {
    assert!(!label.trim().is_empty());
    assert!(label.len() <= MAX_SOURCE_LABEL_BYTES, "{label:?}");
    assert!(!label.chars().any(|c| {
        c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }));
}

fn notes_are_bounded(notes: &[FavoritesImportNote]) {
    assert!(notes.len() <= 64);
    for note in notes {
        if let Some(detail) = &note.detail {
            assert!(detail.len() <= 1024);
        }
    }
}

fn target_is_bounded(target: &ImportTarget, source: Source) {
    match target {
        ImportTarget::Native(path) => {
            let (_, native) = quickthorn_platform::native_names::encode(path.as_os_str());
            assert!(native.len() / 2 <= MAX_SOURCE_LINE_BYTES);
            assert!(
                !quickthorn_core::favorites_interchange::SafeImportText::new(
                    &path.as_os_str().to_string_lossy()
                )
                .had_credentials()
            );
        }
        ImportTarget::Text(text) => {
            assert!(text.as_str().len() <= MAX_SOURCE_LINE_BYTES);
            assert!(!text.had_credentials());
        }
        ImportTarget::Typed(place) => {
            if source == Source::Quickthorn {
                assert!(
                    serde_json::to_vec(&place.target).unwrap().len()
                        <= quickthorn_core::MAX_FAVORITE_TARGET_BYTES
                );
            } else if let FavoriteTarget::Local { segments } = &place.target {
                // GTK decodes one source line before shared store classification.
                assert!(segments.len() <= MAX_SOURCE_LINE_BYTES);
                let decoded_bytes = segments
                    .iter()
                    .map(|segment| match segment {
                        FavoritePathSegment::Text { value } => value.len(),
                        FavoritePathSegment::Native { hex, .. } => hex.len() / 2,
                    })
                    .sum::<usize>();
                assert!(decoded_bytes <= MAX_SOURCE_LINE_BYTES);
            } else {
                panic!("GTK must return a local typed target or a remote descriptor");
            }
        }
        ImportTarget::Remote {
            descriptor,
            relative_path,
            template,
            ..
        } => {
            assert!(!descriptor.host.is_empty());
            assert_ne!(descriptor.port, 0);
            for text in [
                Some(descriptor.host.as_str()),
                Some(descriptor.user.as_str()),
                descriptor.share.as_deref(),
                descriptor.nickname.as_deref(),
                Some(relative_path.as_str()),
                template.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                assert!(text.len() <= MAX_SOURCE_LINE_BYTES);
            }
        }
    }
}

fn check_result(source: Source, bytes: &[u8], result: &Parsed) {
    match result {
        Ok(parsed) => {
            assert_eq!(parsed.source, source);
            let source_limit = if source == Source::Quickthorn {
                MAX_QUICKTHORN_SOURCE_BYTES
            } else {
                MAX_FOREIGN_SOURCE_BYTES
            };
            assert!(bytes.len() as u64 <= source_limit);
            assert!(parsed.entries.len() <= FAVORITES_IMPORT_MAX_CANDIDATES);
            assert!(parsed.groups.len() <= quickthorn_core::MAX_FAVORITE_GROUPS);
            for group in &parsed.groups {
                label_is_safe(group);
            }
            // Menu-only rows can generate reports without becoming candidates.
            assert!(parsed.reports.len() <= bytes.len());
            for report in &parsed.reports {
                notes_are_bounded(std::slice::from_ref(report));
            }
            let mut ids = HashSet::new();
            for entry in &parsed.entries {
                assert!(ids.insert(&entry.id), "source positions must be unique");
                assert!(entry.id.len() <= std::mem::size_of::<usize>() * 3 + 16);
                label_is_safe(&entry.label);
                assert!(entry.menus.len() <= 32);
                for menu in &*entry.menus {
                    label_is_safe(menu);
                }
                notes_are_bounded(&entry.notes);
                assert!(entry.quick_key.is_none_or(|slot| (1..=9).contains(&slot)));
                // Aliases remain unclassified source text until shared classification.
                if let Some(alias) = &entry.alias {
                    // TOML multiline aliases can span many individually bounded lines.
                    assert!(alias.as_str().len() <= bytes.len());
                    assert!(!alias.had_credentials());
                }
                for target in [&entry.primary, &entry.secondary].into_iter().flatten() {
                    target_is_bounded(target, source);
                }
                if entry.reason == Some(Reason::Credentials) {
                    assert_eq!(entry.status, Some(Status::Unsupported));
                    assert!(entry.primary.is_none() && entry.secondary.is_none());
                    assert!(entry.menus.is_empty() && entry.alias.is_none());
                }
            }
        }
        // Exhaustively refuse errors carrying arbitrary source/parser diagnostics.
        Err(Error::LimitExceeded { .. } | Error::InvalidOptions { .. }) => {}
        Err(Error::Syntax { source: actual, .. }) => assert_eq!(*actual, source),
        Err(Error::Encoding { encoding }) => {
            assert!(matches!(
                encoding.as_str(),
                "auto" | "utf-8" | "utf-16le" | "utf-16be" | "codepage:1252"
            ));
        }
        Err(error) => panic!("unexpected byte-parser error: {error:?}"),
    }
}

fn checked_parse(source: Source, bytes: &[u8], encoding: &str) -> Parsed {
    // A panic escapes directly into the test runner and fails the property.
    let first = parse(source, bytes, encoding);
    assert_eq!(first, parse(source, bytes, encoding), "{source:?}");
    check_result(source, bytes, &first);
    first
}

fn document(body: &str) -> String {
    format!("format = 'quickthorn-favorites'\nversion = 1\n{body}")
}

fn quote(value: &str) -> String {
    toml::Value::String(value.into()).to_string()
}

fn xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn utf16(value: &str) -> Vec<u8> {
    [0xff, 0xfe]
        .into_iter()
        .chain(value.encode_utf16().flat_map(u16::to_le_bytes))
        .collect()
}

fn encoding() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "auto",
        "utf-8",
        "utf-16le",
        "windows-1252",
        "codepage:1252",
        "invalid-encoding",
    ])
}

/// Any label except one that could hold sign-in details such as `//user:word@host`:
/// those are refused for their own reason, which the credential tests cover. Without
/// `@` or its encoded form, no text reads as sign-in details.
fn label() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            prop::char::range(' ', '?'),
            prop::char::range('A', '~'),
            Just('界'),
            Just('é'),
            Just('\t'),
            Just('\u{202e}'),
            Just('\u{2066}'),
        ],
        0..180,
    )
    .prop_map(|characters| {
        let label: String = characters.into_iter().collect();
        label.replace("%40", "%41")
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, max_shrink_iters: 512, ..ProptestConfig::default() })]

    #[test]
    fn arbitrary_bytes_never_panic_are_bounded_and_deterministic(
        bytes in prop::collection::vec(any::<u8>(), 0..4096),
        encoding in encoding(),
    ) {
        for source in SOURCES {
            checked_parse(source, &bytes, encoding).ok();
        }
    }

    #[test]
    fn tc_numbering_markers_and_encodings_preserve_only_the_contiguous_menu(
        markers in prop::collection::vec(0_u8..4, 1..24),
        gap in 0_usize..24,
        title in label(),
        wide in any::<bool>(),
    ) {
        let gap = gap.min(markers.len());
        let mut text = "[DirMenu]\n".to_string();
        for (position, marker) in markers.iter().enumerate() {
            if position == gap { continue; }
            let label = match marker {
                0 => "-".into(),
                1 => "--".into(),
                2 => format!("-Group {title}"),
                _ => format!("Own {title}"),
            };
            text.push_str(&format!("menu{}={label}\ncmd{}=cd C:/folder{position}\n", position + 1, position + 1));
        }
        let bytes = if wide { utf16(&text) } else { text.into_bytes() };
        let parsed = checked_parse(Source::TotalCommander, &bytes, "utf-8").unwrap();
        let expected = markers[..gap].iter().filter(|marker| **marker == 3).count();
        prop_assert_eq!(parsed.entries.len(), expected);
        prop_assert!(parsed.entries.iter().all(|entry| entry.primary.is_some()));
    }

    #[test]
    fn tc_signed_values_decode_strictly_without_losing_valid_neighbors(
        title in "[a-zA-Z0-9]{1,40}",
        invalid in prop::sample::select(vec![vec![0xff], vec![0xc0, 0xaf], vec![0xe2, 0x82], vec![0xf4, 0x90, 0x80, 0x80]]),
        trailing in any::<u8>(),
    ) {
        let mut bytes = b"[DirMenu]\nmenu1=".to_vec();
        bytes.extend([0xef, 0xbb, 0xbf]);
        bytes.extend(&invalid);
        bytes.extend(format!("\ncmd1=cd C:/bad\nmenu2=\u{feff}{title}\ncmd2=cd C:/good\n").bytes());
        let parsed = checked_parse(Source::TotalCommander, &bytes, "windows-1252").unwrap();
        prop_assert_eq!(parsed.entries.len(), bytes.windows(b"menu".len()).filter(|chunk| *chunk == b"menu").count());
        prop_assert_eq!(parsed.entries[0].reason, Some(Reason::Encoding));
        prop_assert!(parsed.entries[0].primary.is_none());
        prop_assert_eq!(&parsed.entries[1].label, &title);
        prop_assert!(parsed.entries[1].primary.is_some());
        let mut odd = utf16("[DirMenu]\nmenu1=Folder\ncmd1=cd C:/folder\n");
        odd.push(trailing);
        prop_assert_eq!(checked_parse(Source::TotalCommander, &odd, "auto"), Err(Error::Encoding { encoding: "utf-16le".into() }));
    }

    #[test]
    fn dc_attributes_declarations_and_nesting_keep_real_hotlist_rows(
        title in "[a-zA-Z0-9 <>\"]{1,80}",
        nesting in 0_usize..30,
        mutation in 0_u8..6,
    ) {
        let row = format!("<HotDir Name=\"{}\" Path=\"C:/folder\" Target=\"D:/other\"/>", xml(&format!("Own {title}")));
        let body = format!("<Root>{}<DirectoryHotList>{row}</DirectoryHotList>{}</Root>", "<x>".repeat(nesting), "</x>".repeat(nesting));
        let parsed = checked_parse(Source::DoubleCommander, body.as_bytes(), "auto").unwrap();
        prop_assert_eq!(parsed.entries.len(), body.matches("<HotDir ").count());
        prop_assert_eq!(&parsed.entries[0].label, &format!("Own {title}"));
        prop_assert!(parsed.entries[0].primary.is_some() && parsed.entries[0].secondary.is_some());
        let invalid = match mutation {
            0 => format!("<!DOCTYPE Root [<!ENTITY external SYSTEM 'file:///never-open'>]>{body}"),
            1 => body.replace("Path=\"C:/folder\"", "Path=\"&undefined;\""),
            2 => body.replace("Path=\"C:/folder\"", "Path=\"C:/folder\" Path=\"D:/duplicate\""),
            3 => body.replace("</DirectoryHotList>", "</Wrong>"),
            4 => format!("<?xml version=\"1.0\" encoding=\"windows-1252\"?>{body}"),
            _ => format!("{body}<SecondRoot/>"),
        };
        prop_assert!(checked_parse(Source::DoubleCommander, invalid.as_bytes(), "auto").is_err());
    }

    #[test]
    fn gtk_percent_escapes_preserve_components_and_refuse_encoded_separators(
        middle in "[a-zA-Z0-9 _-]{1,64}",
        bad in prop::sample::select(vec!["%", "%0", "%GG", "%00", "%2F", "%2e%2e"]),
    ) {
        let part = format!("p{middle}z");
        let root = if cfg!(windows) { "file:///C:/base/" } else { "file:///base/" };
        let encoded = part.bytes().map(|byte| format!("%{byte:02X}")).collect::<String>();
        let uri = format!("{root}{encoded}");
        let parsed = checked_parse(Source::Gtk, uri.as_bytes(), "auto").unwrap();
        prop_assert_eq!(parsed.entries.len(), uri.lines().count());
        let Some(ImportTarget::Typed(place)) = &parsed.entries[0].primary else {
            return Err(TestCaseError::fail("percent-encoded local URI must survive"));
        };
        let path = quickthorn_core::favorite_local_path(&place.target).unwrap();
        prop_assert_eq!(path.segments().last().unwrap().as_os_str().to_str(), Some(part.as_str()));
        let invalid = format!("{root}{bad}");
        let parsed = checked_parse(Source::Gtk, invalid.as_bytes(), "auto").unwrap();
        prop_assert_eq!(parsed.entries[0].reason, Some(Reason::InvalidTarget));
        prop_assert!(parsed.entries[0].primary.is_none());
    }

    #[test]
    fn gtk_native_uri_bytes_are_preserved_or_refused_without_loss(
        bytes in prop::collection::vec(0x80_u8..=0xff, 1..20),
    ) {
        let root = if cfg!(windows) { "file:///C:/base/" } else { "file:///base/" };
        let encoded = bytes.iter().map(|byte| format!("%{byte:02x}")).collect::<String>();
        let uri = format!("{root}{encoded}");
        let parsed = checked_parse(Source::Gtk, uri.as_bytes(), "auto").unwrap();
        #[cfg(windows)]
        if let Ok(text) = std::str::from_utf8(&bytes) {
            if !text.chars().any(char::is_control) {
                let Some(ImportTarget::Typed(place)) = &parsed.entries[0].primary else { return Err(TestCaseError::fail("valid native Unicode lost")); };
                let path = quickthorn_core::favorite_local_path(&place.target).unwrap();
                prop_assert_eq!(path.segments().last().unwrap().as_os_str().to_str(), Some(text));
            }
        } else {
            prop_assert_eq!(parsed.entries[0].reason, Some(Reason::Encoding));
            prop_assert!(parsed.entries[0].primary.is_none());
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            // A control character is refused even beside bytes that are not UTF-8.
            if String::from_utf8_lossy(&bytes).chars().any(char::is_control) {
                prop_assert_eq!(parsed.entries[0].reason, Some(Reason::InvalidTarget));
            } else {
                let Some(ImportTarget::Typed(place)) = &parsed.entries[0].primary else { return Err(TestCaseError::fail("native bytes lost")); };
                let path = quickthorn_core::favorite_local_path(&place.target).unwrap();
                prop_assert_eq!(path.segments().last().unwrap().as_os_str().as_bytes(), bytes.as_slice());
            }
        }
    }

    #[test]
    fn portable_unknown_kinds_and_invalid_slots_leave_valid_neighbors(
        title in label(),
        unknown in "future_[a-z]{1,20}",
        slot in any::<i64>(),
    ) {
        let labels = [format!("Before {title}"), format!("Unknown {title}"), format!("After {title}")];
        let mut body = String::new();
        for (position, label) in labels.iter().enumerate() {
            let target = if position == 1 { format!("{{ kind = '{unknown}', opaque = {{ payload = 'discard opaque prose' }} }}") } else { format!("{{ kind = 'template', template = '{{home}}/folder{position}' }}") };
            body.push_str(&format!("[[favorite]]\nlabel = {}\nquick_key = {slot}\ntarget = {target}\n", quote(label)));
        }
        let text = document(&body);
        let parsed = checked_parse(Source::Quickthorn, text.as_bytes(), "auto").unwrap();
        prop_assert_eq!(parsed.entries.len(), labels.len());
        prop_assert_eq!(parsed.entries[1].reason, Some(Reason::UnknownTargetKind));
        prop_assert!(parsed.entries[1].primary.is_none());
        for position in [0, labels.len() - 1] {
            prop_assert!(parsed.entries[position].primary.is_some());
        }
        for entry in &parsed.entries {
            prop_assert_eq!(entry.quick_key, u8::try_from(slot).ok().filter(|slot| (1..=9).contains(slot)));
            prop_assert_eq!(entry.notes.iter().filter(|note| note.kind == quickthorn_api::FavoritesImportNoteKind::QuickKeyInvalid).count(), usize::from(!(1..=9).contains(&slot)));
        }
        prop_assert!(!format!("{parsed:?}").contains("discard opaque prose"), "unknown target prose retained");
    }

    #[test]
    fn portable_strict_document_identifiers_return_only_typed_syntax(
        field in "unknown_[a-z]{1,20}",
        version in 2_i64..=i64::MAX,
        payload in "[a-zA-Z0-9]{12,40}",
    ) {
        for (text, problem) in [
            (document(&format!("{field} = '{payload}'\n")), Syntax::UnknownTopLevelField),
            (format!("format = 'quickthorn-favorites'\nversion = {version}\n"), Syntax::UnsupportedVersion),
            (format!("format = '{payload}'\nversion = 1\n"), Syntax::InvalidDocument),
        ] {
            let result = checked_parse(Source::Quickthorn, text.as_bytes(), "auto");
            prop_assert_eq!(&result, &Err(Error::Syntax { source: Source::Quickthorn, problem }));
            prop_assert!(!format!("{result:?}").contains(&payload), "raw source diagnostic retained");
        }
    }

    #[test]
    fn credentials_are_removed_from_every_parser_and_every_returned_field(
        suffix in "[a-zA-Z0-9]{12,24}",
        form in 0_u8..6,
    ) {
        let secret = format!("UniqueSecret{suffix}");
        let uri = match form {
            0 => format!("sftp://user:{secret}@host/folder"),
            1 => format!("sftp:%2f%2fuser%3a{secret}%40host/folder"),
            2 => format!("sftp://host/folder?password={secret}"),
            3 => format!("sftp://host/folder#token={secret}"),
            4 => format!("sftp://host/folder?bad=%GG%26ACCESS-TOKEN%3D{secret}"),
            _ => format!("sftp://host/folder#refresh%5Ftoken%3D{secret}"),
        };
        let sources = [
            (Source::TotalCommander, format!("[DirMenu]\nmenu1=-{secret}\nmenu2={secret}\ncmd2=cd {uri}\n")),
            (Source::DoubleCommander, format!("<DirectoryHotList><HotDir Name=\"-{secret}\" Path=\"C:/group\"/><HotDir Name=\"{secret}\" Path=\"{}\"/></DirectoryHotList>", xml(&uri))),
            (Source::Gtk, format!("{uri} {secret}")),
            (Source::Quickthorn, document(&format!("[[group]]\nname = '{secret}'\n[[favorite]]\nlabel = '{secret}'\ngroup = '{secret}'\nalias = '{secret}'\ntarget = {{ kind = 'unresolved', path = '{uri}', reason = '{secret}' }}\n"))),
        ];
        for (source, text) in sources {
            let result = checked_parse(source, text.as_bytes(), "utf-8");
            prop_assert!(!format!("{result:?}").contains(&secret), "{source:?} retained source credentials");
            let parsed = result.unwrap();
            prop_assert_eq!(parsed.entries.len(), 1);
            prop_assert_eq!(parsed.entries[0].reason, Some(Reason::Credentials));
        }
    }

    #[test]
    fn encoded_filename_delimiters_are_data_rather_than_secret_parameters(
        value in "[a-zA-Z0-9]{1,40}",
        delimiter in prop::sample::select(vec!["%3Fpassword%3D", "%23token%3D"]),
    ) {
        let uri = format!("file:///C:/base/name{delimiter}{value}");
        let parsed = checked_parse(Source::Gtk, uri.as_bytes(), "auto").unwrap();
        prop_assert_ne!(parsed.entries[0].reason, Some(Reason::Credentials));
        let safe = quickthorn_core::favorites_interchange::SafeImportText::new(&uri);
        prop_assert!(!safe.had_credentials());
        prop_assert_eq!(safe.as_str(), uri.as_str());
    }
}

fn limit(bound: Bound, maximum: usize) -> Parsed {
    Err(Error::LimitExceeded {
        bound,
        limit: maximum as u64,
    })
}

#[test]
fn every_parser_refuses_source_and_line_overflow_before_syntax() {
    for source in SOURCES {
        let maximum = if source == Source::Quickthorn {
            MAX_QUICKTHORN_SOURCE_BYTES
        } else {
            MAX_FOREIGN_SOURCE_BYTES
        } as usize;
        let bytes = vec![b' '; maximum + 1];
        assert_eq!(
            checked_parse(source, &bytes, "auto"),
            limit(Bound::SourceBytes, maximum)
        );
        let line = vec![b' '; MAX_SOURCE_LINE_BYTES + 1];
        assert_eq!(
            checked_parse(source, &line, "utf-8"),
            limit(Bound::LineBytes, MAX_SOURCE_LINE_BYTES)
        );
    }
}

fn rows(source: Source, count: usize) -> String {
    match source {
        Source::TotalCommander => format!("[DirMenu]\n{}", (1..=count).map(|n| format!("menu{n}=Own\ncmd{n}=cd C:/folder{n}\n")).collect::<String>()),
        Source::DoubleCommander => format!("<DirectoryHotList>\n{}</DirectoryHotList>", "<HotDir Name=\"Own\" Path=\"C:/folder\"/>\n".repeat(count)),
        Source::Gtk => "file:///C:/folder Own\n".repeat(count),
        Source::Quickthorn => document(&"[[favorite]]\nlabel = 'Own'\ntarget = { kind = 'template', template = '{home}/folder' }\n".repeat(count)),
        Source::Explorer => unreachable!(),
    }
}

#[test]
fn every_parser_accepts_the_candidate_boundary_and_rejects_the_next_row() {
    for source in SOURCES {
        let exact = rows(source, FAVORITES_IMPORT_MAX_CANDIDATES);
        let parsed = checked_parse(source, exact.as_bytes(), "utf-8").unwrap();
        let count = match source {
            Source::TotalCommander => exact.matches("\nmenu").count(),
            Source::DoubleCommander => exact.matches("<HotDir ").count(),
            Source::Gtk => exact.lines().count(),
            Source::Quickthorn => exact.matches("[[favorite]]").count(),
            Source::Explorer => unreachable!(),
        };
        assert_eq!(parsed.entries.len(), count);
        let overflow = rows(source, count + 1);
        assert_eq!(
            checked_parse(source, overflow.as_bytes(), "utf-8"),
            limit(Bound::Candidates, count)
        );
    }
}

#[test]
fn menu_xml_attribute_group_and_target_boundaries_are_independent() {
    let depth = 32;
    let tc = |levels| {
        format!(
            "[DirMenu]\n{}menu{}=Own\ncmd{}=cd C:/folder\n",
            (1..=levels)
                .map(|n| format!("menu{n}=-Group\n"))
                .collect::<String>(),
            levels + 1,
            levels + 1
        )
    };
    assert_eq!(
        checked_parse(Source::TotalCommander, tc(depth).as_bytes(), "utf-8")
            .unwrap()
            .entries[0]
            .menus
            .len(),
        depth
    );
    assert_eq!(
        checked_parse(Source::TotalCommander, tc(depth + 1).as_bytes(), "utf-8"),
        limit(Bound::MenuDepth, depth)
    );
    let dc = |levels| format!("{}{}", "<x>".repeat(levels), "</x>".repeat(levels));
    assert!(checked_parse(Source::DoubleCommander, dc(depth).as_bytes(), "auto").is_ok());
    assert_eq!(
        checked_parse(Source::DoubleCommander, dc(depth + 1).as_bytes(), "auto"),
        limit(Bound::XmlDepth, depth)
    );
    let attribute = |size| {
        format!(
            "<Root ignored=\"\n{}\n{}\"/>",
            "a".repeat(size / 2),
            "a".repeat(size - size / 2 - 2)
        )
    };
    assert!(checked_parse(
        Source::DoubleCommander,
        attribute(MAX_SOURCE_LINE_BYTES).as_bytes(),
        "auto"
    )
    .is_ok());
    assert_eq!(
        checked_parse(
            Source::DoubleCommander,
            attribute(MAX_SOURCE_LINE_BYTES + 1).as_bytes(),
            "auto"
        ),
        limit(Bound::AttributeBytes, MAX_SOURCE_LINE_BYTES)
    );
    let group_row = "[[group]]\nname = 'Group'\n";
    let groups = document(&group_row.repeat(quickthorn_core::MAX_FAVORITE_GROUPS));
    assert!(checked_parse(Source::Quickthorn, groups.as_bytes(), "auto").is_ok());
    let count = groups.matches("[[group]]").count();
    assert_eq!(
        checked_parse(
            Source::Quickthorn,
            document(&group_row.repeat(count + 1)).as_bytes(),
            "auto"
        ),
        limit(Bound::Groups, count)
    );
    let target = format!(
        "{{ kind = 'future', opaque = [\n{}\n] }}",
        "'payload',\n".repeat(quickthorn_core::MAX_FAVORITE_TARGET_BYTES / "payload".len() + 1)
    );
    let text = document(&format!("[[favorite]]\nlabel = 'Own'\ntarget = {target}\n"));
    assert_eq!(
        checked_parse(Source::Quickthorn, text.as_bytes(), "auto"),
        limit(
            Bound::TargetBytes,
            quickthorn_core::MAX_FAVORITE_TARGET_BYTES
        )
    );
}

#[cfg(windows)]
proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]
    #[test]
    fn portable_windows_native_units_round_trip_unpaired_surrogates(high in 0xd800_u16..=0xdbff) {
        let units = [u16::from(b'a'), high];
        let hex = units.iter().flat_map(|unit| unit.to_le_bytes()).map(|byte| format!("{byte:02x}")).collect::<String>();
        let text = document(&format!("[[favorite]]\nlabel = 'Native'\ntarget = {{ kind = 'local', platform = 'windows', segments = [{{ kind = 'text', value = 'C' }}, {{ kind = 'native', encoding = 'windows-utf16le', hex = '{hex}' }}] }}\n"));
        let parsed = checked_parse(Source::Quickthorn, text.as_bytes(), "auto").unwrap();
        let Some(ImportTarget::Typed(place)) = &parsed.entries[0].primary else { return Err(TestCaseError::fail("unpaired native UTF-16 lost")); };
        let FavoriteTarget::Local { segments } = &place.target else { return Err(TestCaseError::fail("expected local target")); };
        prop_assert_eq!(segments.last(), Some(&FavoritePathSegment::Native { encoding: "windows-utf16le".into(), hex }));
        use std::os::windows::ffi::OsStrExt;
        let path = quickthorn_core::favorite_local_path(&place.target).unwrap();
        prop_assert_eq!(path.segments().last().unwrap().as_os_str().encode_wide().collect::<Vec<_>>(), units.to_vec());
    }
}
