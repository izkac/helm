//! Generated TC menu fixtures isolate navigation, bounds and safe reports.
use quickthorn_api::{
    FavoritesImportBound, FavoritesImportNoteKind as NoteKind, FavoritesImportOptions,
    FavoritesImportStatus as Status, FavoritesImportUnsupportedReason as Reason,
    FavoritesInterchangeError,
};
use quickthorn_core::favorites_interchange::{parse_total_commander, ImportTarget};

#[test]
fn tc_menus_keep_source_positions_targets_accelerators_and_safe_command_reports() {
    let source = b"[Other]\nmenu1=not a hotlist\n[DirMenu]\n\
        menu1=Root\ncmd1=cD /root\nmenu2=-\nmenu3=-Work\nmenu4=-Client A\n\
        menu5=&1 Src\ncmd5=cd /client/src\npath5=/backup\nmenu6=--\n\
        menu7=Command\ncmd7=cm_Search private-argument\nmenu8=--\nmenu9=--\n\
        menu12=Ignored\ncmd12=cd /ignored\nRedirectSection=/never-follow.ini\n";
    let parsed = parse_total_commander(source, &FavoritesImportOptions::default()).expect("TC");
    assert_eq!(
        parsed
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        ["menu1", "menu5", "menu7"]
    );
    let nested = &parsed.entries[1];
    assert_eq!(nested.label, "1 Src");
    assert_eq!(nested.menus.as_ref(), ["Work", "Client A"]);
    assert_eq!(nested.accelerators, ['1']);
    assert!(
        matches!(&nested.primary, Some(ImportTarget::Text(text)) if text.as_str() == "/client/src")
    );
    assert!(
        matches!(&nested.secondary, Some(ImportTarget::Text(text)) if text.as_str() == "/backup")
    );
    let command = &parsed.entries[2];
    assert_eq!(command.status, Some(Status::SkippedCommand));
    assert!(command.primary.is_none());
    assert!(command
        .notes
        .iter()
        .any(|note| note.kind == NoteKind::SkippedCommand
            && note.detail.as_deref() == Some("cm_Search")));
    assert!(!format!("{parsed:?}").contains("private-argument"));
    assert!(parsed
        .reports
        .iter()
        .any(|note| note.kind == NoteKind::IgnoredAfterGap
            && note
                .detail
                .as_deref()
                .is_some_and(|text| text.contains("menu12"))));
    assert!(parsed
        .reports
        .iter()
        .any(|note| note.kind == NoteKind::RedirectNotFollowed
            && note.detail.as_deref() == Some("/never-follow.ini")));
}

#[test]
fn tc_close_at_root_is_ignored_and_unclosed_menus_are_reported() {
    let parsed = parse_total_commander(
        b"[DirMenu]\nmenu1=--\nmenu2=-Open\nmenu3=Folder\ncmd3=cd /folder\n",
        &FavoritesImportOptions::default(),
    )
    .expect("unbalanced source");
    assert_eq!(parsed.entries.len(), 1);
    assert_eq!(parsed.entries[0].menus.as_ref(), ["Open"]);
    assert!(parsed
        .reports
        .iter()
        .any(|note| note.kind == NoteKind::UnclosedSubmenu));
}

#[test]
fn tc_menu_depth_is_bounded_without_a_partial_result() {
    let mut source = "[DirMenu]\n".to_owned();
    for index in 1..=33 {
        source.push_str(&format!("menu{index}=-Group {index}\n"));
    }
    assert_eq!(
        parse_total_commander(source.as_bytes(), &Default::default()).expect_err("depth refused"),
        FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::MenuDepth,
            limit: 32
        }
    );
}

#[test]
fn tc_unsupported_forms_are_preclassified_without_target_io() {
    let targets = [
        ("::{shell}", Some(Reason::ShellNamespace)),
        (r"\\\plugin\folder", Some(Reason::FilesystemPlugin)),
        ("C:relative", Some(Reason::DriveRelative)),
        ("relative/folder", Some(Reason::RelativePath)),
        ("ftp://host/folder", Some(Reason::UnsupportedScheme)),
        ("sftp://user@host/folder", None),
    ];
    let mut source = "[DirMenu]\n".to_owned();
    for (index, (target, _)) in targets.iter().enumerate() {
        let number = index + 1;
        source.push_str(&format!(
            "menu{number}=Entry {number}\ncmd{number}=cd {target}\n"
        ));
    }
    let parsed =
        parse_total_commander(source.as_bytes(), &Default::default()).expect("classify forms");
    assert_eq!(parsed.entries.len(), targets.len());
    for (entry, (_, expected)) in parsed.entries.iter().zip(targets) {
        assert_eq!(entry.reason, expected);
        assert_eq!(entry.status, expected.map(|_| Status::Unsupported));
    }
}

#[test]
fn tc_credentials_are_redacted_in_labels_menus_fallbacks_targets_commands_and_redirects() {
    let source = b"[DirMenu]\nmenu1=-ftp://u:do-not-leak@host/menu\n\
        menu2=ftp://u:do-not-leak@host/label\ncmd2=cd sftp://u:do-not-leak@host/target\n\
        menu3=Safe\ncmd3=cd /safe\npath3=sftp://u:do-not-leak@host/secondary\n\
        menu4=Command\ncmd4=ftp://u:do-not-leak@host/ hidden-argument\n\
        RedirectSection=ftp://u:do-not-leak@host/redirect\n";
    let parsed = parse_total_commander(source, &Default::default()).expect("safe preview source");
    assert!(!format!("{parsed:?}").contains("do-not-leak"));
    assert!(!format!("{parsed:?}").contains("hidden-argument"));
    for entry in parsed.entries.iter().take(2) {
        assert_eq!(entry.reason, Some(Reason::Credentials));
        assert!(entry.primary.is_none() && entry.secondary.is_none());
    }
}

#[test]
fn tc_skipped_command_tokens_are_bounded_by_characters() {
    let token = format!("cm_{}", "界".repeat(100));
    let source = format!("[DirMenu]\nmenu1=Command\ncmd1={token} never-report-this-argument\n");
    let parsed =
        parse_total_commander(source.as_bytes(), &Default::default()).expect("command report");
    let detail = parsed.entries[0]
        .notes
        .iter()
        .find(|note| note.kind == NoteKind::SkippedCommand)
        .and_then(|note| note.detail.as_deref())
        .expect("first token");
    assert_eq!(detail, token.chars().take(80).collect::<String>());
    assert!(!format!("{parsed:?}").contains("never-report-this-argument"));
}

#[test]
fn tc_credential_uri_is_redacted_before_deriving_an_empty_labels_basename() {
    let parsed = parse_total_commander(
        b"[DirMenu]\nmenu1=\ncmd1=cd sftp://user:do-not-leak@host/do-not-leak\n",
        &Default::default(),
    )
    .expect("unsupported credential target");
    assert_eq!(parsed.entries[0].reason, Some(Reason::Credentials));
    assert!(!format!("{parsed:?}").contains("do-not-leak"));
}

#[test]
fn tc_orphan_command_and_path_keys_after_a_gap_are_reported() {
    let parsed = parse_total_commander(
        b"[DirMenu]\nmenu1=First\ncmd1=cd /first\ncmd4=cd /orphan\npath4=/orphan-pair\n",
        &Default::default(),
    )
    .expect("orphan keys");
    assert_eq!(parsed.entries.len(), 1);
    assert!(parsed
        .reports
        .iter()
        .any(|note| note.kind == NoteKind::IgnoredAfterGap
            && note
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("cmd4"))));
}
