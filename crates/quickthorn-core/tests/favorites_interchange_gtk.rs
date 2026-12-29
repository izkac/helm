//! Captured GTK writers and generated hostile URIs exercise parsing without I/O.
use quickthorn_api::{
    ConnectionKind, FavoritePathSegment, FavoriteTarget, FavoritesImportBound,
    FavoritesImportNoteKind as NoteKind, FavoritesImportOptions, FavoritesImportSource,
    FavoritesImportStatus as Status, FavoritesImportSyntaxProblem,
    FavoritesImportUnsupportedReason as Reason, FavoritesInterchangeError,
    FAVORITES_IMPORT_MAX_CANDIDATES,
};
use quickthorn_core::favorites_interchange::{
    parse_double_commander, parse_gtk_bookmarks, parse_total_commander, ImportTarget,
    ParsedFavoritesSource, MAX_FOREIGN_SOURCE_BYTES, MAX_SOURCE_LINE_BYTES,
};

#[test]
fn captured_gtk3_and_gtk4_writers_preserve_rows_labels_and_remote_destinations() {
    for bytes in [
        include_bytes!("fixtures/favorites-interchange/gtk-3.24.43.bookmarks").as_slice(),
        include_bytes!("fixtures/favorites-interchange/gtk-4.16.5.bookmarks").as_slice(),
    ] {
        let source = std::str::from_utf8(bytes).expect("captured UTF-8 writer");
        let parsed = parse_gtk_bookmarks(bytes).expect("captured GTK writer");
        assert_eq!(parsed.source, FavoritesImportSource::Gtk);
        assert_eq!(parsed.entries.len(), source.lines().count());
        for (position, (entry, line)) in parsed.entries.iter().zip(source.lines()).enumerate() {
            assert_eq!(entry.id, format!("line{}", position + 1));
            let expected_label = line.split_once(' ').map_or_else(
                || line.rsplit('/').next().expect("last URI component"),
                |(_, label)| label,
            );
            assert_eq!(entry.label, expected_label);
        }
        let sftp = &parsed.entries[1];
        assert!(
            matches!(&sftp.primary, Some(ImportTarget::Remote { descriptor, relative_path, .. })
            if descriptor.kind == ConnectionKind::Sftp && descriptor.host == "dev.example"
                && descriptor.port == 22 && descriptor.user == "fixture" && relative_path == "var/log")
        );
        let smb = &parsed.entries[2];
        assert!(
            matches!(&smb.primary, Some(ImportTarget::Remote { descriptor, relative_path, .. })
            if descriptor.kind == ConnectionKind::Smb && descriptor.host == "nas.example"
                && descriptor.port == 445 && descriptor.share.as_deref() == Some("projects")
                && relative_path == "src")
        );
        assert_eq!(
            parsed.entries.last().expect("trash row").reason,
            Some(Reason::UnsupportedScheme)
        );
        #[cfg(windows)]
        assert_eq!(parsed.entries[0].reason, Some(Reason::ForeignPlatform));
        #[cfg(unix)]
        assert_local(
            &parsed.entries[0].primary,
            &["home", "fixture", "My Projects"],
        );
    }
}

#[test]
fn gtk_labels_keep_spaces_ampersands_and_source_line_ids() {
    let parsed = parse_gtk_bookmarks(
        b"\nsftp://host/a R&D && exact  spaces \r\n\nsftp://host/last%20part\n",
    )
    .expect("GTK rows");
    assert_eq!(
        parsed
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        ["line2", "line4"]
    );
    assert_eq!(parsed.entries[0].label, "R&D && exact  spaces ");
    assert!(parsed.entries[0].accelerators.is_empty());
    assert_eq!(parsed.entries[1].label, "last part");
    assert!(parsed.entries[1]
        .notes
        .iter()
        .any(|note| note.kind == NoteKind::EmptyLabelFallback));
}

#[test]
fn gtk_sanitizes_labels_and_shortens_utf8_from_the_left() {
    let label = format!("\u{1}\u{202e}{}尾", "é".repeat(160));
    let input = format!("sftp://host/a {label}\nsftp://host/fallback \u{1}\u{2067}\n");
    let parsed = parse_gtk_bookmarks(input.as_bytes()).expect("sanitized labels");
    let first = &parsed.entries[0];
    assert!(first.label.len() <= 256);
    assert!(first.label.starts_with('…') && first.label.ends_with('尾'));
    for kind in [
        NoteKind::ControlsRemoved,
        NoteKind::BidiRemoved,
        NoteKind::LabelShortened,
    ] {
        assert!(first.notes.iter().any(|note| note.kind == kind));
    }
    assert_eq!(parsed.entries[1].label, "fallback");
}

#[test]
fn gtk_remote_components_decode_once_without_guessing_connection_ids() {
    let parsed = parse_gtk_bookmarks(b"SFTP://a%20b@EXAMPLE.test:2222/a%20b/%252e\nsmb://user@nas:1445/My%20Share/dir/\nsftp://[2001:db8::1]/\n").expect("remote URI subset");
    assert!(
        matches!(&parsed.entries[0].primary, Some(ImportTarget::Remote { descriptor, relative_path, template: None, view: None })
        if descriptor.host == "EXAMPLE.test" && descriptor.port == 2222 && descriptor.user == "a b" && relative_path == "a b/%2e")
    );
    assert!(
        matches!(&parsed.entries[1].primary, Some(ImportTarget::Remote { descriptor, relative_path, .. })
        if descriptor.port == 1445 && descriptor.share.as_deref() == Some("My Share") && relative_path == "dir")
    );
    assert!(
        matches!(&parsed.entries[2].primary, Some(ImportTarget::Remote { descriptor, relative_path, .. })
        if descriptor.host == "2001:db8::1" && descriptor.port == 22 && relative_path.is_empty())
    );
}

#[test]
fn gtk_credentials_discard_the_entire_target_and_label_including_repeated_secrets() {
    for uri in [
        "sftp://user:needle_password@host/needle_password",
        "sftp://user%3Aneedle_password%40host/needle_password",
        "smb://user:needle_password@host/share/needle_password",
        "file://user:needle_password@host/share/needle_password",
        "trash://user:needle_password@host/needle_password",
        "sftp:/\u{202e}/user:needle_password@host/needle_password",
        "sftp://user%3Aneedle_password%0a%40host/needle_password",
        "sftp:%2f%2fuser%3Aneedle_password%40host/needle_password",
        "sftp:%2f%2fuser%3Aneedle_password%40host/%",
    ] {
        let input = format!("{uri} needle_password\n");
        let result = parse_gtk_bookmarks(input.as_bytes());
        let displayed = format!("{result:?}");
        assert!(
            !displayed.contains("needle_password"),
            "secret escaped redaction"
        );
        let entry = &result.expect("unsupported candidate retained").entries[0];
        assert_eq!(entry.status, Some(Status::Unsupported));
        assert_eq!(entry.reason, Some(Reason::Credentials));
        assert!(entry.primary.is_none());
        assert_eq!(entry.label, "Imported folder");
    }
}

#[test]
fn gtk_credential_bearing_labels_are_redacted() {
    for label in [
        "See sftp://u:needle_password@h/private",
        "See sftp:%2f%2fu%3Aneedle_password%40h/private",
        "See %broken and sftp:%2f%2fu%3Aneedle_password%40h/private",
    ] {
        let parsed = parse_gtk_bookmarks(format!("sftp://host/a {label}\n").as_bytes())
            .expect("safe target");
        assert!(!format!("{parsed:?}").contains("needle_password"));
        assert_eq!(parsed.entries[0].label, "[credentials removed]");
    }
}

#[test]
fn gtk_redacted_labels_still_report_removed_controls_and_bidi() {
    let parsed = parse_gtk_bookmarks(
        "sftp://host/a See sftp:%2f%2fu%3Aneedle_password%40h\u{1}\u{202e}\n".as_bytes(),
    )
    .expect("redacted label");
    assert!(!format!("{parsed:?}").contains("needle_password"));
    for kind in [NoteKind::ControlsRemoved, NoteKind::BidiRemoved] {
        assert!(parsed.entries[0].notes.iter().any(|note| note.kind == kind));
    }
}

#[test]
fn gtk_suffix_credentials_redact_fallbacks_and_repeated_labels_but_keep_neighbors() {
    for uri in [
        "sftp://host/folder?password=needle_password",
        "sftp://host/folder#access_token=needle_password",
        "smb://host/share/a?view=grid&%50ASSWORD%3Dneedle_password",
        "sftp://host/a#refresh%5Ftoken%3Dneedle_password",
        "sftp://host/a?bad=%GG%26TOKEN%3Dneedle_password",
        "file:/path?password=needle_password",
    ] {
        for label in ["", " needle_password\t\u{202e}"] {
            let source = format!("{uri}{label}\nsftp://user@[::1]:22/safe Safe neighbor\n");
            let parsed =
                parse_gtk_bookmarks(source.as_bytes()).expect("retained safe and unsafe rows");
            assert!(!format!("{parsed:?}").contains("needle_password"));
            let entry = &parsed.entries[0];
            assert_eq!(entry.reason, Some(Reason::Credentials));
            assert_eq!(entry.label, "Imported folder");
            assert!(entry.primary.is_none());
            if !label.is_empty() {
                for kind in [NoteKind::ControlsRemoved, NoteKind::BidiRemoved] {
                    assert!(entry.notes.iter().any(|note| note.kind == kind));
                }
            }
            assert_eq!(parsed.entries[1].label, "Safe neighbor");
            assert!(
                matches!(&parsed.entries[1].primary, Some(ImportTarget::Remote { descriptor, relative_path, .. }) if descriptor.host == "::1" && descriptor.user == "user" && relative_path == "safe")
            );
        }
    }
}

#[test]
fn tc_and_dc_suffix_credentials_clear_row_context_and_keep_digits_and_neighbors() {
    for uri in [
        "sftp://host/folder?password=needle_password",
        "sftp://host/folder#refresh%5Ftoken%3Dneedle_password",
        "sftp://host/a?bad=%GG%26TOKEN%3Dneedle_password",
    ] {
        let tc = format!("[DirMenu]\nmenu1=-Group needle_password\ncmd1=\nmenu2=&1needle_password &X\t\u{202e}\ncmd2=cd {uri}\nmenu3=--\ncmd3=\nmenu4=Safe neighbor\ncmd4=cd /safe\n");
        let escaped = uri.replace('&', "&amp;");
        let dc = format!("<doublecmd><DirectoryHotList><HotDir Name=\"-Group needle_password\" Path=\"\"/><HotDir Name=\"&amp;1needle_password &amp;X&#x9;&#x202e;\" Path=\"{escaped}\"/><HotDir Name=\"--\" Path=\"\"/><HotDir Name=\"Safe neighbor\" Path=\"/safe\"/></DirectoryHotList></doublecmd>");
        for parsed in [
            parse_total_commander(tc.as_bytes(), &FavoritesImportOptions::default())
                .expect("TC URI suffix"),
            parse_double_commander(dc.as_bytes()).expect("DC URI suffix"),
        ] {
            assert!(!format!("{parsed:?}").contains("needle_password"));
            assert_eq!(parsed.entries.len(), 2);
            let entry = &parsed.entries[0];
            assert_eq!(entry.label, "Imported folder");
            assert!(entry.menus.is_empty());
            assert!(entry.primary.is_none() && entry.secondary.is_none());
            assert_eq!(entry.reason, Some(Reason::Credentials));
            assert_eq!(entry.accelerators, ['1']);
            for kind in [NoteKind::ControlsRemoved, NoteKind::BidiRemoved] {
                assert!(entry.notes.iter().any(|note| note.kind == kind));
            }
            assert_eq!(parsed.entries[1].label, "Safe neighbor");
            assert!(
                matches!(&parsed.entries[1].primary, Some(ImportTarget::Text(text)) if text.as_str() == "/safe")
            );
        }
    }
}

#[test]
fn gtk_rejects_invalid_uri_boundaries_ports_escapes_and_path_syntax() {
    for uri in [
        "sftp://host//",
        "sftp://",
        "sftp://host:",
        "sftp://host:0/a",
        "sftp://host:65536/a",
        "sftp://host:-1/a",
        "sftp://a@b@host/a",
        "sftp://[broken]/a",
        "sftp://host/a?query",
        "sftp://host/a#fragment",
        "sftp://host/a%",
        "sftp://host/a%GG",
        "sftp://host/a%00b",
        "sftp://host/%2e%2e/a",
        "sftp://host/./a",
        "sftp://host/a//b",
        "sftp://host/a%2fb",
        "sftp://host/a%5cb",
        "sftp://host/%ff",
        "sftp://host/a\tb",
        "sftp://ho%2fst/a",
        "sftp://user%40host@other/a",
        "sftp://host/~/dir",
        "sftp://user;fingerprint=x@host/a",
        "sftp://host/a;type=d",
        "smb://host/",
        "smb://host/share/../a",
        "smb://host/share/a%5cb",
        "file://localhost:22/a",
        "file://user@host/share",
        "file:///a%2fb",
        "file:///a/../b",
        "file:///a?query",
        "file:////host/share",
    ] {
        let parsed =
            parse_gtk_bookmarks(format!("{uri} Invalid\n").as_bytes()).expect("unsupported row");
        let entry = &parsed.entries[0];
        assert_eq!(entry.reason, Some(Reason::InvalidTarget), "{uri}");
        assert_eq!(entry.status, Some(Status::Unsupported));
        assert!(entry.primary.is_none());
    }
}

#[test]
fn gtk_virtual_and_unknown_schemes_are_candidates_with_typed_reasons() {
    for uri in [
        "trash:///",
        "recent:",
        "network:///",
        "ftp://host/a",
        "javascript:alert(1)",
    ] {
        let parsed =
            parse_gtk_bookmarks(format!("{uri} Unsupported\n").as_bytes()).expect("retained row");
        assert_eq!(parsed.entries[0].reason, Some(Reason::UnsupportedScheme));
        assert!(parsed.entries[0].primary.is_none());
    }
}

#[test]
fn gtk_file_authorities_are_preserved_for_shared_unc_classification() {
    let uri = "file://nas.example/Share/byte%FF/last%20part";
    let parsed = parse_gtk_bookmarks(uri.as_bytes()).expect("lossless staged file URI");
    let entry = &parsed.entries[0];
    assert!(matches!(&entry.primary, Some(ImportTarget::Text(text)) if text.as_str() == uri));
    assert_eq!(entry.label, "last part");
    assert!(entry.status.is_none());
}

#[test]
fn gtk_file_paths_follow_native_platform_rules() {
    let parsed = parse_gtk_bookmarks(b"file:///C:/My%20Projects\nfile://localhost/home/u/data\n")
        .expect("platform policy");
    #[cfg(windows)]
    {
        assert_local(&parsed.entries[0].primary, &["C", "My Projects"]);
        assert_eq!(parsed.entries[1].reason, Some(Reason::ForeignPlatform));
    }
    #[cfg(unix)]
    {
        assert_eq!(parsed.entries[0].reason, Some(Reason::ForeignPlatform));
        assert_local(&parsed.entries[1].primary, &["home", "u", "data"]);
    }
}

#[test]
fn gtk_native_file_root_and_separators_do_not_change_the_destination() {
    #[cfg(windows)]
    {
        let parsed =
            parse_gtk_bookmarks(b"file:///C:/\nfile:///C:/a%5cb\n").expect("native file forms");
        assert_local(&parsed.entries[0].primary, &["C"]);
        assert_eq!(parsed.entries[1].reason, Some(Reason::InvalidTarget));
    }
    #[cfg(unix)]
    {
        let parsed = parse_gtk_bookmarks(b"file:///\nfile:///a%5cb\n").expect("native file forms");
        assert_local(&parsed.entries[0].primary, &[]);
        assert_local(&parsed.entries[1].primary, &["a\\b"]);
    }
}

#[test]
fn gtk_non_utf8_file_bytes_are_never_lossily_converted() {
    let parsed =
        parse_gtk_bookmarks(b"file:///C:/byte%FF\nfile:///home/byte%FF\n").expect("byte paths");
    #[cfg(windows)]
    {
        assert_eq!(parsed.entries[0].reason, Some(Reason::Encoding));
        assert_eq!(parsed.entries[1].reason, Some(Reason::ForeignPlatform));
    }
    #[cfg(unix)]
    {
        assert_eq!(parsed.entries[0].reason, Some(Reason::ForeignPlatform));
        let Some(ImportTarget::Typed(place)) = &parsed.entries[1].primary else {
            panic!("native path")
        };
        let FavoriteTarget::Local { segments } = &place.target else {
            panic!("local target")
        };
        assert_eq!(
            segments.last(),
            Some(&FavoritePathSegment::Native {
                encoding: "unix-bytes".into(),
                hex: "62797465ff".into()
            })
        );
    }
}

#[test]
fn gtk_source_byte_bound_is_a_typed_error_without_partial_results() {
    let bytes = vec![b'a'; MAX_FOREIGN_SOURCE_BYTES as usize + 1];
    assert_eq!(
        parse_gtk_bookmarks(&bytes),
        Err(FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::SourceBytes,
            limit: MAX_FOREIGN_SOURCE_BYTES
        })
    );
}

#[test]
fn gtk_line_byte_bound_is_a_typed_error_without_partial_results() {
    let bytes = vec![b'a'; MAX_SOURCE_LINE_BYTES + 1];
    assert_eq!(
        parse_gtk_bookmarks(&bytes),
        Err(FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::LineBytes,
            limit: MAX_SOURCE_LINE_BYTES as u64
        })
    );
}

#[test]
fn gtk_candidate_bound_is_a_typed_error_without_partial_results() {
    let bytes = b"sftp://host/a A\n".repeat(FAVORITES_IMPORT_MAX_CANDIDATES + 1);
    assert_eq!(
        parse_gtk_bookmarks(&bytes),
        Err(FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::Candidates,
            limit: FAVORITES_IMPORT_MAX_CANDIDATES as u64
        })
    );
    let exact = b"sftp://host/a A\n".repeat(FAVORITES_IMPORT_MAX_CANDIDATES);
    assert_eq!(
        parse_gtk_bookmarks(&exact)
            .expect("exact candidate bound")
            .entries
            .len(),
        FAVORITES_IMPORT_MAX_CANDIDATES
    );
}

#[test]
fn gtk_non_utf8_source_returns_only_a_typed_error() {
    let result = parse_gtk_bookmarks(b"sftp://u:needle_password@h/a\n\xff");
    assert_eq!(
        result,
        Err(FavoritesInterchangeError::Syntax {
            source: FavoritesImportSource::Gtk,
            problem: FavoritesImportSyntaxProblem::InvalidUtf8
        })
    );
    assert!(!format!("{result:?}").contains("needle_password"));
}

#[test]
fn tc_primary_or_secondary_credentials_clear_repeated_secrets_from_row_context() {
    let secret = "sftp://u:needle_password@host/path/needle_password";
    for (command, primary, secondary) in [
        ("cd", secret, "/other"),
        ("cd", "/safe", secret),
        ("needle_password", secret, "/other"),
    ] {
        let source = format!("[DirMenu]\nmenu1=-Group needle_password\ncmd1=\nmenu2=&1needle_password &X\t\u{202e}\ncmd2={command} {primary}\npath2={secondary}\nmenu3=--\ncmd3=\n");
        let parsed = parse_total_commander(source.as_bytes(), &FavoritesImportOptions::default())
            .expect("TC row");
        assert_credential_row_redacted(parsed);
    }
}

#[test]
fn dc_primary_or_secondary_credentials_clear_repeated_secrets_from_row_context() {
    let secret = "sftp://u:needle_password@host/path/needle_password";
    for (primary, secondary) in [(secret, "/other"), ("/safe", secret)] {
        let source = format!("<doublecmd><DirectoryHotList><HotDir Name=\"-Group needle_password\" Path=\"\"/><HotDir Name=\"&amp;1needle_password &amp;X&#x9;&#x202e;\" Path=\"{primary}\" Target=\"{secondary}\"/><HotDir Name=\"--\" Path=\"\"/></DirectoryHotList></doublecmd>");
        let parsed = parse_double_commander(source.as_bytes()).expect("DC row");
        assert_credential_row_redacted(parsed);
    }
}

fn assert_credential_row_redacted(parsed: ParsedFavoritesSource) {
    assert!(!format!("{parsed:?}").contains("needle_password"));
    assert_eq!(parsed.entries.len(), 1);
    let entry = &parsed.entries[0];
    assert_eq!(entry.label, "Imported folder");
    assert!(entry.menus.is_empty());
    assert_eq!(entry.accelerators, ['1']);
    assert!(entry.primary.is_none() && entry.secondary.is_none());
    assert_eq!(entry.reason, Some(Reason::Credentials));
    for kind in [NoteKind::ControlsRemoved, NoteKind::BidiRemoved] {
        assert!(entry.notes.iter().any(|note| note.kind == kind));
    }
}

fn assert_local(target: &Option<ImportTarget>, expected: &[&str]) {
    let expected = FavoriteTarget::Local {
        segments: expected
            .iter()
            .map(|value| FavoritePathSegment::Text {
                value: (*value).into(),
            })
            .collect(),
    };
    assert!(
        matches!(target, Some(ImportTarget::Typed(place)) if place.target == expected),
        "typed native destination"
    );
}
