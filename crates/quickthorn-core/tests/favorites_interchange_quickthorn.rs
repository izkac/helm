use quickthorn_api::{
    ConnectionKind, FavoritePathSegment, FavoriteTarget, FavoritesImportBound,
    FavoritesImportNoteKind, FavoritesImportSource, FavoritesImportStatus,
    FavoritesImportSyntaxProblem as Syntax, FavoritesImportUnsupportedReason as Reason,
    FavoritesInterchangeError,
};
use quickthorn_core::favorites_interchange::{parse_quickthorn_favorites, ImportTarget};

fn document(body: &str) -> String {
    format!("format = \"quickthorn-favorites\"\nversion = 1\n{body}")
}

fn one_target(target: &str) -> String {
    document(&format!(
        "[[favorite]]\nlabel = 'Folder'\ntarget = {target}\n"
    ))
}

fn syntax(problem: Syntax) -> FavoritesInterchangeError {
    FavoritesInterchangeError::Syntax {
        source: FavoritesImportSource::Quickthorn,
        problem,
    }
}

#[test]
fn document_identifiers_top_level_fields_and_syntax_fail_safely() {
    let secret = "needle_password";
    let cases = [
        (
            format!("version = 1\n# {secret}"),
            Syntax::MissingRequiredField,
        ),
        (
            "format = 'quickthorn-favorites'".into(),
            Syntax::MissingRequiredField,
        ),
        (
            document("extra = 'needle_password'"),
            Syntax::UnknownTopLevelField,
        ),
        (
            "format = 'other'\nversion = 1".into(),
            Syntax::InvalidDocument,
        ),
        (
            "format = 'quickthorn-favorites'\nversion = 2".into(),
            Syntax::UnsupportedVersion,
        ),
        (
            "format = 'quickthorn-favorites'\nversion = 'needle_password'".into(),
            Syntax::InvalidDocument,
        ),
        (
            document("[[favorite]]\nlabel = 'needle_password"),
            Syntax::InvalidDocument,
        ),
    ];
    let (actual, expected): (Vec<_>, Vec<_>) = cases
        .into_iter()
        .map(|(text, expected)| {
            (
                parse_quickthorn_favorites(text.as_bytes()).err(),
                Some(syntax(expected)),
            )
        })
        .unzip();
    assert_eq!(actual, expected);
    assert!(!format!("{actual:?}").contains(secret));
    assert_eq!(
        parse_quickthorn_favorites(&[0xff]).unwrap_err(),
        syntax(Syntax::InvalidUtf8)
    );
    assert!(parse_quickthorn_favorites(document("").as_bytes())
        .unwrap()
        .entries
        .is_empty());
}

#[test]
fn unknown_target_kind_is_one_unsupported_candidate_between_valid_neighbors() {
    let targets = [
        "{ kind = 'template', template = '{home}/before' }",
        "{ kind = 'future', opaque = { token_data = ['discard this opaque data'] } }",
        "{ kind = 'template', template = '{home}/after' }",
    ];
    let body = targets
        .iter()
        .map(|target| format!("[[favorite]]\nlabel = 'Entry'\ntarget = {target}\n"))
        .collect::<String>();
    let parsed = parse_quickthorn_favorites(document(&body).as_bytes()).unwrap();
    assert_eq!(parsed.entries.len(), targets.len());
    let unsupported = parsed
        .entries
        .iter()
        .filter(|entry| entry.status == Some(FavoritesImportStatus::Unsupported))
        .collect::<Vec<_>>();
    assert_eq!(
        unsupported.len(),
        targets
            .iter()
            .filter(|target| target.contains("'future'"))
            .count()
    );
    assert_eq!(unsupported[0].reason, Some(Reason::UnknownTargetKind));
    assert!(unsupported[0].primary.is_none());
    for position in [0, targets.len() - 1] {
        assert!(matches!(
            parsed.entries[position].primary,
            Some(ImportTarget::Typed(_))
        ));
        assert_eq!(
            parsed.entries[position].id,
            format!("favorite{}", position + 1)
        );
    }
    assert!(!format!("{parsed:?}").contains("opaque data"));
}

#[test]
fn explicit_group_order_is_independent_of_first_favorite_and_names_are_literal() {
    let declared = ["-Second &2", "First &1"];
    let mut body = declared
        .iter()
        .map(|name| format!("[[group]]\nname = '{name}'\n"))
        .collect::<String>();
    for name in declared.iter().rev() {
        body.push_str(&format!("[[favorite]]\nlabel = '-literal &1'\ngroup = '{name}'\ntarget = {{ kind = 'template', template = '{{home}}/folder' }}\n"));
    }
    let parsed = parse_quickthorn_favorites(document(&body).as_bytes()).unwrap();
    assert_eq!(parsed.groups, declared);
    for (entry, name) in parsed.entries.iter().zip(declared.iter().rev()) {
        assert_eq!(entry.label, "-literal &1");
        assert_eq!(&*entry.menus, [name.to_string()]);
        assert!(entry.accelerators.is_empty());
    }
}

#[test]
fn controls_bidi_empty_and_long_unicode_labels_are_sanitized_with_notes() {
    let body = "[[group]]\nname = \"Wo\\trk\\u202e\"\n[[favorite]]\nlabel = \"Quick\\tthorn\\u2066\"\ngroup = \"Wo\\trk\\u202e\"\ntarget = { kind = 'template', template = '{home}/folder' }\n";
    let parsed = parse_quickthorn_favorites(document(body).as_bytes()).unwrap();
    assert_eq!(parsed.groups, ["Work"]);
    assert_eq!(parsed.entries[0].label, "Quickthorn");
    assert_eq!(&*parsed.entries[0].menus, ["Work"]);
    for kind in [
        FavoritesImportNoteKind::ControlsRemoved,
        FavoritesImportNoteKind::BidiRemoved,
    ] {
        assert!(parsed.entries[0].notes.iter().any(|note| note.kind == kind));
    }
    for label in ["".into(), "界".repeat(100)] {
        let body = format!("[[favorite]]\nlabel = '{label}'\ntarget = {{ kind = 'template', template = '{{home}}/folder' }}\n");
        let entry = parse_quickthorn_favorites(document(&body).as_bytes())
            .unwrap()
            .entries
            .remove(0);
        assert!(!entry.label.trim().is_empty());
        assert!(
            entry.label.len() <= quickthorn_core::favorites_interchange::MAX_SOURCE_LABEL_BYTES
        );
        let kind = if label.is_empty() {
            FavoritesImportNoteKind::EmptyLabelFallback
        } else {
            FavoritesImportNoteKind::LabelShortened
        };
        assert!(entry.notes.iter().any(|note| note.kind == kind));
    }
}

#[test]
fn pair_views_and_both_template_variants_keep_their_typed_contents() {
    let local = "{home}/Reports/{yyyy-mm}";
    let remote = "logs/{yyyy-mm-dd}";
    let text = document(&format!("[[favorite]]\nlabel = 'Pair'\nkind = 'pair'\nleft = {{ kind = 'template', template = '{local}', view = {{ filter = '*.rs', hidden = 'show', sort = {{ key = 'mtime', direction = 'desc' }}, landing = 'newest-file' }} }}\nright = {{ kind = 'remote_template', template = '{remote}', connection = {{ kind = 'sftp', host = 'dev.example', port = 2222, user = 'me', nickname = 'Dev' }}, view = {{ hidden = 'hide' }} }}\n"));
    let entry = parse_quickthorn_favorites(text.as_bytes())
        .unwrap()
        .entries
        .remove(0);
    assert_eq!(entry.status, None);
    let Some(ImportTarget::Typed(left)) = entry.primary else {
        panic!("left template")
    };
    assert_eq!(
        left.target,
        FavoriteTarget::Template {
            template: local.into()
        }
    );
    let view = left.view.unwrap();
    assert_eq!(view.filter.as_deref(), Some("*.rs"));
    assert_eq!(
        view.sort.unwrap().direction,
        quickthorn_api::FavoriteSortDirection::Desc
    );
    assert_eq!(
        view.landing,
        Some(quickthorn_api::FavoriteLanding::NewestFile)
    );
    let Some(ImportTarget::Remote {
        descriptor,
        relative_path,
        template,
        view,
    }) = entry.secondary
    else {
        panic!("right template")
    };
    assert_eq!(descriptor.kind, ConnectionKind::Sftp);
    assert_eq!(descriptor.host, "dev.example");
    assert_eq!(descriptor.port, 2222);
    assert_eq!(descriptor.user, "me");
    assert_eq!(descriptor.nickname.as_deref(), Some("Dev"));
    assert_eq!(relative_path, "");
    assert_eq!(template.as_deref(), Some(remote));
    assert_eq!(
        view.unwrap().hidden,
        Some(quickthorn_api::FavoriteHiddenEntries::Hide)
    );
}

#[test]
fn remote_descriptor_and_provider_relative_path_are_preserved_without_ids() {
    let path = "projects/Quickthorn";
    let text = one_target(&format!("{{ kind = 'remote', path = '{path}', connection = {{ kind = 'smb', host = 'nas.example', port = 445, user = 'me', share = 'Work', nickname = 'NAS' }} }}"));
    let parsed = parse_quickthorn_favorites(text.as_bytes()).unwrap();
    let Some(ImportTarget::Remote {
        descriptor,
        relative_path,
        template,
        view,
    }) = &parsed.entries[0].primary
    else {
        panic!("remote")
    };
    assert_eq!(descriptor.kind, ConnectionKind::Smb);
    assert_eq!(descriptor.share.as_deref(), Some("Work"));
    assert_eq!(relative_path, path);
    assert!(template.is_none() && view.is_none());
}

#[test]
fn repair_needed_entries_keep_safe_path_and_a_fixed_safe_repair_reason() {
    let path = "/old/unknown";
    let secret = "needle_password";
    let text = one_target(&format!(
        "{{ kind = 'unresolved', path = '{path}', reason = 'Password was {secret}' }}"
    ));
    let parsed = parse_quickthorn_favorites(text.as_bytes()).unwrap();
    let entry = &parsed.entries[0];
    assert_eq!(entry.status, Some(FavoritesImportStatus::Unsupported));
    assert_eq!(entry.reason, Some(Reason::UnresolvedEntry));
    let Some(ImportTarget::Typed(target)) = &entry.primary else {
        panic!("repair path")
    };
    assert_eq!(
        target.target,
        FavoriteTarget::UnresolvedLegacy {
            path: path.into(),
            reason: "Imported entry needs repair".into()
        }
    );
    assert!(!format!("{parsed:?}").contains(secret));
}

#[test]
fn credential_target_redacts_the_whole_row_and_its_unused_group_declaration() {
    let secret = "needle_password";
    let targets = [
        format!("{{ kind = 'unresolved', path = 'ftp://u:{secret}@host/dir', reason = '{secret}' }}"),
        format!("{{ kind = 'future', opaque = {{ password = '{secret}' }} }}"),
        format!("{{ kind = 'remote', path = 'safe', connection = {{ kind = 'sftp', host = 'host', port = 22, user = 'u', password = '{secret}' }} }}"),
        format!("{{ kind = 'remote', path = 'safe', connection = {{ kind = 'sftp', host = 'host', port = 22, user = 'u:{secret}' }} }}"),
        format!("{{ kind = 'remote', path = 'safe', connection = {{ kind = 'sftp', host = 'u:{secret}@host', port = 22, user = 'u' }} }}"),
        format!("{{ kind = 'unresolved', path = 'sftp:%2f%2fu%3A{secret}%40host/%', reason = 'bad' }}"),
        format!("{{ kind = 'template', template = '{{home}}/safe', view = {{ filter = 'ftp://u:{secret}@host/folder' }} }}"),
    ];
    for target in targets {
        let body = format!("[[group]]\nname = '{secret}'\n[[favorite]]\nlabel = '{secret}'\ngroup = '{secret}'\nalias = '{secret}'\nquick_key = 3\ntarget = {target}\n");
        let parsed = parse_quickthorn_favorites(document(&body).as_bytes()).unwrap();
        assert!(!format!("{parsed:?}").contains(secret));
        let entry = &parsed.entries[0];
        assert_eq!(entry.reason, Some(Reason::Credentials));
        assert_eq!(entry.status, Some(FavoritesImportStatus::Unsupported));
        assert!(entry.primary.is_none() && entry.secondary.is_none() && entry.alias.is_none());
        assert!(entry.menus.is_empty() && parsed.groups.is_empty());
        assert_eq!(entry.label, "Imported folder");
    }
}

#[test]
fn uri_suffix_credentials_redact_unresolved_paths_and_descriptor_metadata() {
    for uri in [
        "sftp://u@host/folder?password=needle_password",
        "sftp://host/folder#access_token=needle_password",
        "sftp://host/a?bad=%GG%26%50ASSWORD%3Dneedle_password",
        "file:/path?password=needle_password",
    ] {
        for target in [
            format!("{{ kind = 'unresolved', path = '{uri}', reason = 'repair' }}"),
            format!("{{ kind = 'remote', path = 'safe', connection = {{ kind = 'sftp', host = 'host', port = 22, user = 'u', nickname = '{uri}' }} }}"),
        ] {
            let body = format!("[[group]]\nname = 'needle_password'\n[[group]]\nname = 'Safe group'\n[[favorite]]\nlabel = \"needle_password\\t\\u202E\"\ngroup = 'needle_password'\nalias = 'needle_password'\nquick_key = 4\ntarget = {target}\n[[favorite]]\nlabel = 'Safe neighbor'\ngroup = 'Safe group'\nalias = 'safe'\ntarget = {{ kind = 'template', template = '{{home}}/safe' }}\n");
            let parsed = parse_quickthorn_favorites(document(&body).as_bytes()).expect("portable credential suffix");
            assert!(!format!("{parsed:?}").contains("needle_password"));
            let entry = &parsed.entries[0];
            assert_eq!(entry.reason, Some(Reason::Credentials));
            assert_eq!(entry.label, "Imported folder");
            assert!(entry.menus.is_empty() && entry.alias.is_none());
            assert!(entry.primary.is_none() && entry.secondary.is_none());
            assert_eq!(entry.quick_key, Some(4));
            for kind in [FavoritesImportNoteKind::ControlsRemoved, FavoritesImportNoteKind::BidiRemoved] {
                assert!(entry.notes.iter().any(|note| note.kind == kind));
            }
            assert_eq!(parsed.groups, ["Safe group"]);
            assert_eq!(parsed.entries[1].label, "Safe neighbor");
            assert_eq!(parsed.entries[1].alias.as_ref().map(|alias| alias.as_str()), Some("safe"));
            assert!(matches!(parsed.entries[1].primary, Some(ImportTarget::Typed(_))));
        }
    }
}

#[test]
fn unresolved_literal_encoded_question_filename_is_preserved() {
    let path = "file:///path/name%3Fpassword%3Dordinary";
    let target = format!("{{ kind = 'unresolved', path = '{path}', reason = 'repair' }}");
    let parsed = parse_quickthorn_favorites(one_target(&target).as_bytes())
        .expect("literal encoded filename");
    assert_eq!(parsed.entries[0].reason, Some(Reason::UnresolvedEntry));
    assert!(
        matches!(&parsed.entries[0].primary, Some(ImportTarget::Typed(place)) if matches!(&place.target, FavoriteTarget::UnresolvedLegacy { path: actual, .. } if actual == path))
    );
}

#[test]
fn known_invalid_target_shapes_are_unsupported() {
    let invalid = [
        "{ kind = 'local', path = 'relative' }",
        "{ kind = 'local', path = '/both', platform = 'unix', segments = [] }",
        "{ kind = 'local', segments = [] }",
        "{ kind = 'template', template = '{unknown}/folder' }",
        "{ kind = 'template', template = '{home}/folder', view = { filter = '' } }",
        "{ kind = 'remote', path = '../escape', connection = { kind = 'sftp', host = 'host', port = 22, user = 'u' } }",
        "{ kind = 'remote', path = '/absolute', connection = { kind = 'sftp', host = 'host', port = 22, user = 'u' } }",
        "{ kind = 'remote_template', template = '{home}/folder', connection = { kind = 'sftp', host = 'host', port = 22, user = 'u' } }",
        "{ kind = 'remote', path = '', connection = { kind = 'smb', host = 'host', port = 445, user = 'u' } }",
        "{ kind = 'remote', path = '', connection = { kind = 'sftp', host = 'host', port = 22, user = 'u', id = 'forbidden-id' } }",
    ];
    for target in invalid {
        let parsed = parse_quickthorn_favorites(one_target(target).as_bytes()).unwrap();
        assert_eq!(
            parsed.entries[0].status,
            Some(FavoritesImportStatus::Unsupported),
            "{target}"
        );
        assert!(parsed.entries[0].primary.is_none(), "{target}");
    }
}

#[test]
fn pair_body_mixtures_are_unsupported() {
    let target = "{ kind = 'template', template = '{home}/folder' }";
    for body in [
        format!("kind = 'pair'\ntarget = {target}\nleft = {target}\nright = {target}"),
        format!("left = {target}\nright = {target}"),
        format!("kind = 'pair'\nleft = {target}"),
    ] {
        let parsed = parse_quickthorn_favorites(
            document(&format!("[[favorite]]\nlabel = 'Bad'\n{body}")).as_bytes(),
        )
        .unwrap();
        assert_eq!(parsed.entries[0].reason, Some(Reason::InvalidTarget));
    }
}

#[test]
fn native_segments_preserve_non_unicode_identity_and_require_matching_platform() {
    #[cfg(windows)]
    let (platform, encoding, hex, segments) = (
        "windows",
        "windows-utf16le",
        "610000d8",
        "{ kind = 'text', value = 'C' },",
    );
    #[cfg(unix)]
    let (platform, encoding, hex, segments) = ("unix", "unix-bytes", "61ff", "");
    let target = format!("{{ kind = 'local', platform = '{platform}', segments = [{segments} {{ kind = 'native', encoding = '{encoding}', hex = '{hex}' }}] }}");
    let parsed = parse_quickthorn_favorites(one_target(&target).as_bytes()).unwrap();
    let Some(ImportTarget::Typed(place)) = &parsed.entries[0].primary else {
        panic!("native target")
    };
    let FavoriteTarget::Local { segments } = &place.target else {
        panic!("local target")
    };
    assert_eq!(
        segments.last(),
        Some(&FavoritePathSegment::Native {
            encoding: encoding.into(),
            hex: hex.into()
        })
    );
    let path = quickthorn_core::favorite_local_path(&place.target).unwrap();
    assert!(path
        .segments()
        .last()
        .unwrap()
        .as_os_str()
        .to_str()
        .is_none());
    let foreign = if cfg!(windows) { "unix" } else { "windows" };
    let parsed = parse_quickthorn_favorites(
        one_target(&target.replace(
            &format!("platform = '{platform}'"),
            &format!("platform = '{foreign}'"),
        ))
        .as_bytes(),
    )
    .unwrap();
    assert_eq!(parsed.entries[0].reason, Some(Reason::ForeignPlatform));
}

#[test]
fn expanded_local_identity_over_target_bound_is_a_global_limit_error() {
    let root = if cfg!(windows) { "C:/" } else { "/" };
    let components = vec![FavoritePathSegment::Text { value: "x".into() }; 3000];
    assert!(
        serde_json::to_vec(&FavoriteTarget::Local {
            segments: components.clone()
        })
        .unwrap()
        .len()
            > quickthorn_core::MAX_FAVORITE_TARGET_BYTES
    );
    let path = format!("{root}{}", vec!["x"; components.len()].join("/"));
    let text = one_target(&format!("{{ kind = 'local', path = '{path}' }}"));
    assert_eq!(
        parse_quickthorn_favorites(text.as_bytes()).err(),
        Some(FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::TargetBytes,
            limit: quickthorn_core::MAX_FAVORITE_TARGET_BYTES as u64
        })
    );
}

fn limit(bound: FavoritesImportBound, size: usize) -> FavoritesInterchangeError {
    FavoritesInterchangeError::LimitExceeded {
        bound,
        limit: size as u64,
    }
}

#[test]
fn pure_reader_enforces_source_bytes_before_parsing() {
    use quickthorn_core::favorites_interchange::MAX_QUICKTHORN_SOURCE_BYTES;
    assert_eq!(
        parse_quickthorn_favorites(&vec![b' '; MAX_QUICKTHORN_SOURCE_BYTES as usize + 1]).err(),
        Some(limit(
            FavoritesImportBound::SourceBytes,
            MAX_QUICKTHORN_SOURCE_BYTES as usize
        ))
    );
}

#[test]
fn pure_reader_enforces_line_bytes_before_parsing() {
    use quickthorn_core::favorites_interchange::MAX_SOURCE_LINE_BYTES;
    assert_eq!(
        parse_quickthorn_favorites(&vec![b' '; MAX_SOURCE_LINE_BYTES + 1]).err(),
        Some(limit(
            FavoritesImportBound::LineBytes,
            MAX_SOURCE_LINE_BYTES
        ))
    );
}

#[test]
fn pure_reader_enforces_candidate_count_and_accepts_exact_bound() {
    let row =
        "[[favorite]]\nlabel = 'X'\ntarget = { kind = 'template', template = '{home}/folder' }\n";
    let cap = quickthorn_api::FAVORITES_IMPORT_MAX_CANDIDATES;
    let exact = document(&row.repeat(cap));
    assert_eq!(
        parse_quickthorn_favorites(exact.as_bytes())
            .unwrap()
            .entries
            .len(),
        cap
    );
    assert_eq!(
        parse_quickthorn_favorites(document(&row.repeat(cap + 1)).as_bytes()).err(),
        Some(limit(FavoritesImportBound::Candidates, cap))
    );
}

#[test]
fn pure_reader_enforces_group_count_and_accepts_exact_bound() {
    let group = "[[group]]\nname = 'G'\n";
    let groups = quickthorn_core::MAX_FAVORITE_GROUPS;
    assert!(parse_quickthorn_favorites(document(&group.repeat(groups)).as_bytes()).is_ok());
    assert_eq!(
        parse_quickthorn_favorites(document(&group.repeat(groups + 1)).as_bytes()).err(),
        Some(limit(FavoritesImportBound::Groups, groups))
    );
}

#[test]
fn pure_reader_enforces_raw_target_bytes() {
    let target = format!(
        "{{ kind = 'local', platform = '{}', segments = [\n{}\n] }}",
        if cfg!(windows) { "windows" } else { "unix" },
        "{ kind = 'text', value = 'large-component' },\n".repeat(2200)
    );
    assert_eq!(
        parse_quickthorn_favorites(one_target(&target).as_bytes()).err(),
        Some(limit(
            FavoritesImportBound::TargetBytes,
            quickthorn_core::MAX_FAVORITE_TARGET_BYTES
        ))
    );
}

#[test]
fn checked_portable_example_parses_all_declared_variants() {
    let text = include_str!("../favorites-export.toml.example");
    let parsed = parse_quickthorn_favorites(text.as_bytes()).unwrap();
    assert_eq!(parsed.entries.len(), text.matches("[[favorite]]").count());
    assert!(parsed.entries.iter().any(|entry| entry.secondary.is_some()));
    assert!(parsed
        .entries
        .iter()
        .any(|entry| entry.reason == Some(Reason::UnresolvedEntry)));
    assert!(parsed
        .entries
        .iter()
        .any(|entry| matches!(entry.primary, Some(ImportTarget::Remote { .. }))));
}

fn native_path() -> &'static str {
    if cfg!(windows) {
        r"C:\Projects\quickthorn"
    } else {
        "/home/me/Projects/quickthorn"
    }
}

#[test]
fn portable_reader_keeps_literal_label_alias_slot_and_native_target() {
    let label = "-Quickthorn &1";
    let alias = "quickthorn";
    let slot = 1;
    let text = document(&format!(
        "[[favorite]]\nlabel = '{label}'\nalias = '{alias}'\nquick_key = {slot}\ntarget = {{ kind = 'local', path = '{}' }}\n",
        native_path()
    ));
    let parsed = parse_quickthorn_favorites(text.as_bytes()).expect("portable file");
    assert_eq!(parsed.source, FavoritesImportSource::Quickthorn);
    assert_eq!(parsed.entries.len(), text.matches("[[favorite]]").count());
    let entry = &parsed.entries[0];
    assert_eq!(entry.label, label);
    assert_eq!(entry.alias.as_ref().unwrap().as_str(), alias);
    assert_eq!(entry.quick_key, Some(slot));
    assert!(entry.accelerators.is_empty());
    assert_eq!(entry.status, None);
    let Some(ImportTarget::Typed(target)) = &entry.primary else {
        panic!("expected typed local target");
    };
    let expected = if cfg!(windows) {
        vec!["C", "Projects", "quickthorn"]
    } else {
        vec!["home", "me", "Projects", "quickthorn"]
    };
    assert_eq!(
        target.target,
        FavoriteTarget::Local {
            segments: expected
                .into_iter()
                .map(|value| FavoritePathSegment::Text {
                    value: value.into()
                })
                .collect()
        }
    );
}

#[test]
fn invalid_quick_key_integers_are_dropped_with_notes_without_losing_neighbors() {
    let slots = [1_i64, -1, 0, 10, 256, 999, 9, 7, 7, i64::MIN, i64::MAX];
    let body = slots.iter().enumerate().map(|(position, slot)| format!(
        "[[favorite]]\nlabel = 'Entry {position}'\nquick_key = {slot}\ntarget = {{ kind = 'template', template = '{{home}}/folder{position}' }}\n"
    )).collect::<String>();
    let parsed = parse_quickthorn_favorites(document(&body).as_bytes())
        .expect("invalid slots do not invalidate the document");
    assert_eq!(parsed.entries.len(), slots.len());
    for (position, (entry, slot)) in parsed.entries.iter().zip(slots).enumerate() {
        let valid = (1..=9).contains(&slot);
        assert_eq!(entry.label, format!("Entry {position}"));
        assert_eq!(entry.quick_key, valid.then(|| u8::try_from(slot).unwrap()));
        assert_eq!(entry.status, None);
        assert!(matches!(entry.primary, Some(ImportTarget::Typed(_))));
        let invalid_notes = entry
            .notes
            .iter()
            .filter(|note| serde_json::to_value(note.kind).unwrap() == "quick_key_invalid")
            .collect::<Vec<_>>();
        assert_eq!(invalid_notes.len(), usize::from(!valid));
        assert!(invalid_notes.iter().all(|note| note.detail.is_none()));
    }
}
