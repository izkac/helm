//! Real DC saves plus generated hostile XML exercise the bounded parser.
use quickthorn_api::{
    FavoritesImportBound, FavoritesImportNoteKind as NoteKind, FavoritesImportSource,
    FavoritesImportStatus as Status, FavoritesImportSyntaxProblem, FavoritesInterchangeError,
};
use quickthorn_core::favorites_interchange::{parse_double_commander, ImportTarget};

#[test]
fn captured_dc_windows_and_linux_saves_keep_groups_pairs_variables_and_commands() {
    for (bytes, primary, secondary) in [
        (
            include_bytes!("fixtures/favorites-interchange/dc-1.1.32-windows.xml").as_slice(),
            r"C:\Windows",
            r"C:\Windows\System32",
        ),
        (
            include_bytes!("fixtures/favorites-interchange/dc-1.1.32-linux.xml").as_slice(),
            "/home/fixture/source",
            "/home/fixture/backup",
        ),
    ] {
        let parsed = parse_double_commander(bytes).expect("actual DC save");
        assert_eq!(
            parsed
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["hotdir2", "hotdir3", "hotdir4"]
        );
        let docs = &parsed.entries[0];
        assert_eq!(docs.label, "Docs");
        assert_eq!(docs.menus.as_ref(), ["Work"]);
        assert!(
            matches!(&docs.primary, Some(ImportTarget::Text(text)) if text.as_str() == primary)
        );
        assert!(
            matches!(&docs.secondary, Some(ImportTarget::Text(text)) if text.as_str() == secondary)
        );
        assert!(docs
            .notes
            .iter()
            .any(|note| note.kind == NoteKind::SortIgnored));
        assert!(
            matches!(&parsed.entries[1].primary, Some(ImportTarget::Text(text)) if text.as_str().starts_with("%COMMANDER_PATH%"))
        );
        assert_eq!(parsed.entries[2].status, Some(Status::SkippedCommand));
        assert!(parsed.entries[2].primary.is_none());
    }
}

#[test]
fn dc_ignores_unrelated_elements_and_entries_without_both_name_and_path() {
    let xml = b"<doublecmd><Other><HotDir Name=\"Outside\" Path=\"/outside\"/></Other>\
        <DirectoryHotList><Unknown><HotDir Name=\"Nested\" Path=\"/nested\"/></Unknown>\
        <HotDir Name=\"No path\"/><HotDir Path=\"/no-name\"/>\
        <HotDir Name=\"Kept &amp;&amp; exact\" Path=\"/folder\" Custom=\"ignored\"/>\
        </DirectoryHotList></doublecmd>";
    let parsed = parse_double_commander(xml).expect("unrelated settings ignored");
    assert_eq!(
        parsed
            .entries
            .iter()
            .map(|entry| entry.label.as_str())
            .collect::<Vec<_>>(),
        ["Kept & exact"]
    );
}

#[test]
fn dc_rejects_actual_doctypes_without_expanding_declared_entities() {
    let xml = b"<!DOCTYPE doublecmd [<!ENTITY a \"payload\"><!ENTITY b \"&a;&a;&a;\">\
        <!ENTITY external SYSTEM \"file:///never-read\">]><doublecmd><DirectoryHotList>\
        <HotDir Name=\"&b;\" Path=\"/folder\"/></DirectoryHotList></doublecmd>";
    assert_eq!(
        parse_double_commander(xml).expect_err("DTD refused before expansion"),
        FavoritesInterchangeError::Syntax {
            source: FavoritesImportSource::DoubleCommander,
            problem: FavoritesImportSyntaxProblem::DoctypeForbidden
        }
    );
}

#[test]
fn dc_allows_literal_doctype_text_in_comments_and_cdata() {
    let xml = b"<doublecmd><!-- <!DOCTYPE harmless> --><Text><![CDATA[<!DOCTYPE harmless>]]></Text>\
        <DirectoryHotList><HotDir Name=\"Folder\" Path=\"/folder\"/></DirectoryHotList></doublecmd>";
    assert_eq!(
        parse_double_commander(xml)
            .expect("not a DTD event")
            .entries
            .len(),
        1
    );
}

#[test]
fn dc_bounds_total_xml_depth_even_outside_the_hotlist() {
    let xml = format!("{}{}", "<r>".repeat(33), "</r>".repeat(33));
    assert_eq!(
        parse_double_commander(xml.as_bytes()).expect_err("depth refused"),
        FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::XmlDepth,
            limit: 32
        }
    );
}

#[test]
fn dc_bounds_raw_attribute_values_before_decoding_even_when_ignored() {
    let cap = 64 * 1024;
    let value = format!("{}\n{}", "x".repeat(cap / 2), "y".repeat(cap / 2));
    let xml = format!("<doublecmd unrelated=\"{value}\"><DirectoryHotList/></doublecmd>");
    assert_eq!(
        parse_double_commander(xml.as_bytes()).expect_err("attribute refused"),
        FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::AttributeBytes,
            limit: cap as u64
        }
    );
}

#[test]
fn dc_rejects_non_utf8_declarations_and_truncated_documents() {
    assert!(matches!(
        parse_double_commander(b"<?xml version=\"1.0\" encoding=\"windows-1252\"?><doublecmd/>"),
        Err(FavoritesInterchangeError::Encoding { .. })
    ));
    assert!(matches!(
        parse_double_commander(
            b"<doublecmd><DirectoryHotList><HotDir Name=\"Folder\" Path=\"/folder\"/>"
        ),
        Err(FavoritesInterchangeError::Syntax { .. })
    ));
}

#[test]
fn dc_credentials_and_command_arguments_never_enter_the_source_model() {
    let xml = b"<doublecmd><DirectoryHotList>\
        <HotDir Name=\"-sftp://u:do-not-leak@host/menu\" Path=\"\"/>\
        <HotDir Name=\"\" Path=\"sftp://u:do-not-leak@host/do-not-leak\"/>\
        <HotDir Name=\"Command\" Path=\"CM_Search private-argument\"/>\
        </DirectoryHotList></doublecmd>";
    let parsed = parse_double_commander(xml).expect("safe source");
    assert!(!format!("{parsed:?}").contains("do-not-leak"));
    assert!(!format!("{parsed:?}").contains("private-argument"));
    assert_eq!(parsed.entries[0].status, Some(Status::Unsupported));
    assert_eq!(parsed.entries[1].status, Some(Status::SkippedCommand));
}

#[test]
fn dc_candidate_and_source_caps_apply_to_direct_parser_calls() {
    let entry = "<HotDir Name=\"Folder\" Path=\"/folder\"/>\n";
    let xml = format!(
        "<doublecmd><DirectoryHotList>{}</DirectoryHotList></doublecmd>",
        entry.repeat(10_001)
    );
    assert_eq!(
        parse_double_commander(xml.as_bytes()).expect_err("candidate cap"),
        FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::Candidates,
            limit: 10_000
        }
    );
    assert_eq!(
        parse_double_commander(&vec![b' '; 8 * 1024 * 1024 + 1]).expect_err("source cap"),
        FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::SourceBytes,
            limit: 8 * 1024 * 1024
        }
    );
}
