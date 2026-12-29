#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use quickthorn_api::AliasPathInvalidReason as Reason;
use quickthorn_api::{FavoriteRecord, FavoriteTarget, FolderDestinationInput, FolderResolveArgs};
use quickthorn_core::{alias_key, parse_alias_path};
use quickthorn_core::{favorite_local_target, FavoriteSnapshot, FavoriteStore, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use std::ffi::OsStr;
use std::sync::Arc;

fn local(path: &str) -> FavoriteTarget {
    favorite_local_target(&VPath::parse(path).unwrap())
}
fn fixture(
    records: Vec<FavoriteRecord>,
) -> (Workspace, Arc<FakeVfs>, tempfile::TempDir, FavoriteStore) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .dir("/active")
            .dir("/base")
            .dir("/base/src")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, VPath::parse("/active").unwrap(), VPath::root()).unwrap();
    for pane in [
        quickthorn_api::PaneSide::Left,
        quickthorn_api::PaneSide::Right,
    ] {
        while !ws
            .column(pane)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(temp.path().join("favorites.toml"));
    let snapshot: FavoriteSnapshot =
        serde_json::from_value(serde_json::json!({"version":3,"revision":7,"favorite":records}))
            .unwrap();
    std::fs::write(store.path(), toml::to_string(&snapshot).unwrap()).unwrap();
    ws.attach_hotlist_store(store.clone()).unwrap();
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, std::time::Duration::ZERO));
    }
    (ws, vfs, temp, store)
}
fn aliased(id: &str, alias: &str, target: FavoriteTarget) -> FavoriteRecord {
    let mut row = FavoriteRecord::folder(id, format!("Label {id}"), target);
    row.alias = Some(alias.into());
    row
}
fn resolve(
    ws: &Workspace,
    text: &str,
) -> quickthorn_core::Result<quickthorn_api::ResolvedFolderDestination> {
    ws.resolve_folder_destination(FolderResolveArgs {
        project: None,
        dynamic_resolution: None,
        path: Some(text.into()),
        favorite_id: None,
        target: None,
        source: Default::default(),
        context: None,
        side: None,
    })
}

/// A bare drive (`C:`, as cmd.exe accepts) opens the drive root; a
/// drive-relative path (`C:logs`) stays refused.
#[test]
fn bare_drive_letter_opens_the_drive_root() {
    let (ws, _vfs, _temp, _store) = fixture(Vec::new());
    for text in ["C:", "c:"] {
        let result = resolve(&ws, text);
        if cfg!(windows) {
            assert_eq!(result.expect(text).target, local("/C"), "{text}");
        } else {
            assert!(result.is_err(), "{text}");
        }
    }
    let error = resolve(&ws, "C:logs").expect_err("drive-relative path");
    assert!(
        error.to_string().contains("absolute path supported"),
        "{error}"
    );
}

#[test]
fn resolution_cached_thousand_aliases_both_pick_only_seams_and_remote() {
    let records: Vec<_> = (0..1000)
        .map(|n| {
            aliased(
                &format!("f{n}"),
                &format!("alias{n}"),
                local(&format!("/base{n}")),
            )
        })
        .collect();
    let (mut ws, vfs, temp, store) = fixture(records.clone());
    let connections = quickthorn_core::ConnectionStore::at(temp.path().join("connections.toml"));
    let saved = connections
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Offline test".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: "offline.invalid".into(),
            port: 22,
            username: "fixture".into(),
            remote_root: None,
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .unwrap();
    ws.set_connection_store(connections.clone());
    let mut remote = aliased(
        "remote",
        "server",
        FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: "base".into(),
        },
    );
    if let quickthorn_api::FavoritePlace::Folder(folder) = &mut remote.place {
        folder.view = Some(quickthorn_api::FavoriteViewPreset {
            filter: Some("must-not-apply".into()),
            ..Default::default()
        });
    }
    store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Add { record: remote },
        )
        .unwrap();
    ws.attach_hotlist_store(store.clone()).unwrap();
    let before = ws.session_snapshot();
    let attempts = (
        ws.connection_attempts().pending_count(),
        ws.connection_attempts().retained_count(),
        ws.connection_attempts().generation(),
    );
    std::fs::write(store.path(), "broken = [").unwrap();
    std::fs::write(connections.path(), "broken = [").unwrap();
    for record in &records {
        let text = format!("@{}/x/../literal/", record.alias.as_deref().unwrap());
        let destination = resolve(&ws, &text).unwrap();
        let alias = destination.alias.unwrap();
        let mut expected =
            quickthorn_core::favorite_local_path(record.folder_target().unwrap()).unwrap();
        expected.push("literal".into());
        assert_eq!(destination.target, favorite_local_target(&expected));
        assert_eq!(alias.target, destination.target);
        assert_eq!(alias.favorite_id, record.id);
        assert!(alias.directory_intent);
        assert!(!alias.bare);
        let transfer = ws
            .resolve_transfer_destination(quickthorn_api::FolderDestinationArgs {
                input: FolderDestinationInput::Path {
                    dynamic_resolution: None,
                    text: text.clone(),
                },
                context: None,
                generation: 42,
            })
            .unwrap();
        assert_eq!(transfer.alias, Some(alias));
        assert_eq!(transfer.generation, 42);
        assert_eq!(transfer.destination.target, destination.target);
        assert!(matches!(
            transfer.destination.availability,
            quickthorn_api::FolderDestinationAvailability::Available
        ));
    }
    let remote = resolve(&ws, "@server/logs").unwrap();
    assert_eq!(
        remote.target,
        FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: "base/logs".into()
        }
    );
    assert_eq!(
        remote.alias.as_ref().unwrap().connection_label.as_deref(),
        Some(saved.nickname.as_str())
    );
    let transfer = ws
        .resolve_transfer_destination(quickthorn_api::FolderDestinationArgs {
            input: FolderDestinationInput::Path {
                dynamic_resolution: None,
                text: "@server/logs".into(),
            },
            context: None,
            generation: 43,
        })
        .unwrap();
    assert_eq!(transfer.alias, remote.alias);
    assert!(matches!(
        transfer.destination.availability,
        quickthorn_api::FolderDestinationAvailability::NotConnected { .. }
    ));
    assert_eq!(ws.session_snapshot(), before);
    assert_eq!(
        (
            ws.connection_attempts().pending_count(),
            ws.connection_attempts().retained_count(),
            ws.connection_attempts().generation()
        ),
        attempts
    );
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
}

#[test]
fn resolution_pair_refuses_and_repair_is_typed_without_using_compatibility_target() {
    let mut pair = aliased("pair", "pair", local("/left"));
    pair.place = quickthorn_api::FavoritePlace::Pair {
        left: local("/left").into(),
        right: local("/right").into(),
    };
    let repair = aliased(
        "repair",
        "repair",
        FavoriteTarget::UnresolvedLegacy {
            path: "/old".into(),
            reason: "Choose its replacement".into(),
        },
    );
    let forgotten = aliased(
        "forgotten",
        "forgotten",
        FavoriteTarget::SavedConnection {
            connection_id: "missing".into(),
            relative_path: "base".into(),
        },
    );
    let (ws, vfs, _temp, _) = fixture(vec![pair, repair, forgotten]);
    for (text, expected) in [
        ("@pair/x", "not_a_folder_destination"),
        ("@repair/x", "target_needs_repair"),
        ("@forgotten/x", "target_needs_repair"),
    ] {
        let error: quickthorn_api::ApiError = resolve(&ws, text).unwrap_err().into();
        assert_eq!(
            serde_json::to_value(error).unwrap()["kind"]["AliasPath"]["error"]["kind"],
            expected
        );
    }
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
}

fn alias_error(ws: &Workspace, text: &str) -> quickthorn_api::AliasPathError {
    let error: quickthorn_api::ApiError = resolve(ws, text).unwrap_err().into();
    match error.kind {
        quickthorn_api::ApiErrorKind::AliasPath { error } => *error,
        other => panic!("expected typed alias error, got {other:?}"),
    }
}

#[test]
fn errors_unknown_prefix_labels_legacy_tokens_and_literal_hint() {
    let mut records = vec![
        aliased("logs", "logs", local("/logs")),
        aliased("local", "local", local("/local")),
    ];
    for n in 0..8 {
        let mut record =
            FavoriteRecord::folder(format!("label{n}"), "src", local(&format!("/src{n}")));
        if n == 0 {
            record.alias = Some("invalid legacy".into());
        }
        records.push(record);
    }
    let (mut ws, vfs, _temp, _) = fixture(records.clone());
    let before = ws.session_snapshot();
    for (text, ids) in [
        ("@lo", vec!["logs", "local"]),
        (
            "@src",
            vec!["label0", "label1", "label2", "label3", "label4"],
        ),
        ("@eaDir", vec![]),
    ] {
        match alias_error(&ws, text) {
            quickthorn_api::AliasPathError::UnknownAlias {
                entered_name,
                suggestions,
                literal_hint,
                ..
            } => {
                assert_eq!(entered_name, &text[1..]);
                assert_eq!(literal_hint, format!("./{text}"));
                assert_eq!(
                    suggestions
                        .iter()
                        .map(|s| s.favorite_id.as_str())
                        .collect::<Vec<_>>(),
                    ids
                );
            }
            error => panic!("{error:?}"),
        }
    }
    let window = ws
        .folder_search(quickthorn_api::FolderSearchArgs {
            text: "invalid legacy".into(),
            ..Default::default()
        })
        .unwrap();
    let row = window
        .rows
        .iter()
        .find(|row| row.favorite_id.as_deref() == Some("label0"))
        .unwrap();
    assert!(!row.alias_token.as_ref().unwrap().usable);
    assert_eq!(
        row.alias_token.as_ref().unwrap().reason,
        Some(Reason::ForbiddenCharacter)
    );
    assert_eq!(ws.session_snapshot(), before);
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
}

#[test]
fn errors_unavailable_no_store_failed_load_and_no_valid_index() {
    let (mut ws, _vfs, _temp, store) = fixture(vec![aliased("logs", "logs", local("/logs"))]);
    std::fs::write(store.path(), "broken = [").unwrap();
    ws.attach_hotlist_store(store).unwrap_err();
    assert!(matches!(
        alias_error(&ws, "@logs"),
        quickthorn_api::AliasPathError::AliasUnavailable {
            cause: quickthorn_api::AliasUnavailableCause::LoadFailed,
            diagnostic: Some(_),
            ..
        }
    ));
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(
            FakeVfs::builder()
                .dir("/")
                .build()
                .with_kind(ProviderKind::Local),
        ),
    );
    let empty = Workspace::new(mounts, VPath::root(), VPath::root()).unwrap();
    assert!(matches!(
        alias_error(&empty, "@logs"),
        quickthorn_api::AliasPathError::AliasUnavailable {
            cause: quickthorn_api::AliasUnavailableCause::NoStore,
            ..
        }
    ));
    let parsed = parse_alias_path(OsStr::new("@logs")).unwrap().unwrap();
    assert!(matches!(
        quickthorn_core::AliasIndex::default().resolve(&parsed, |_| None),
        Err(quickthorn_api::AliasPathError::AliasUnavailable {
            cause: quickthorn_api::AliasUnavailableCause::NoValidRevision,
            ..
        })
    ));
}

#[test]
fn completion_cache_only_exact_then_saved_order_bounded_and_raw_generation() {
    let mut records: Vec<_> = (0..300)
        .rev()
        .map(|n| {
            aliased(
                &format!("f{n}"),
                &format!("p{n:03}"),
                local(&format!("/p{n}")),
            )
        })
        .collect();
    records.push(aliased("exact", "P", local("/exact")));
    records.push(aliased("invalid", "p bad", local("/legacy")));
    let (ws, vfs, _temp, store) = fixture(records.clone());
    std::fs::write(store.path(), "broken = [").unwrap();
    let observe = |text: &str, generation, limit| {
        ws.folder_search(quickthorn_api::FolderSearchArgs {
            text: text.into(),
            generation,
            alias_len: limit,
            ..Default::default()
        })
    };
    let page = observe("@p", 41, 20).unwrap();
    assert_eq!(page.text, "@p");
    assert_eq!(page.generation, 41);
    assert!(page.path_input);
    let completions = match page.entry.unwrap() {
        quickthorn_api::FolderEntryObservation::Alias {
            outcome,
            completions: Some(window),
        } => {
            assert!(matches!(
                *outcome,
                quickthorn_api::AliasPathOutcome::Resolved { .. }
            ));
            window
        }
        other => panic!("{other:?}"),
    };
    let expected: Vec<_> = std::iter::once(records[300].id.as_str())
        .chain(records[..300].iter().map(|r| r.id.as_str()))
        .take(20)
        .collect();
    assert_eq!(
        completions
            .rows
            .iter()
            .map(|r| r.favorite_id.as_str())
            .collect::<Vec<_>>(),
        expected
    );
    assert!(completions.more);
    assert!(completions
        .rows
        .iter()
        .all(|row| row.insert_text == format!("@{}/", row.alias)));
    let page = observe("@p", 42, 50).unwrap();
    let quickthorn_api::FolderEntryObservation::Alias {
        completions: Some(page),
        ..
    } = page.entry.unwrap()
    else {
        panic!("alias observation")
    };
    assert_eq!(page.rows.len(), 50);
    assert!(page.more);
    let quickthorn_api::FolderEntryObservation::Alias {
        completions: Some(page),
        ..
    } = observe("@", 43, 20).unwrap().entry.unwrap()
    else {
        panic!("empty prefix completion")
    };
    assert_eq!(page.rows.len(), 20);
    assert!(page.more);
    assert!(observe("@p", 44, 51).is_err());
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
    for (text, alias) in [(" @p", false), ("work @p", false), ("@p/", true)] {
        let page = observe(text, 45, 20).unwrap();
        assert_eq!(
            matches!(
                page.entry,
                Some(quickthorn_api::FolderEntryObservation::Alias { .. })
            ),
            alias
        );
    }
}

#[test]
fn completion_local_child_retains_alias_text_typed_target_and_stale_generations() {
    let (mut ws, _vfs, _temp, _) = fixture(vec![aliased("proj", "proj", local("/base"))]);
    let context = ws.capture_folder_context(None);
    let args = quickthorn_api::FolderCompletionArgs {
        dynamic_resolution: None,
        intent: "alias-child".into(),
        generation: 1,
        text: "@proj/s".into(),
        context: context.clone(),
        len: 20,
    };
    ws.begin_folder_completion(args.clone()).unwrap();
    let page = loop {
        let page = ws.folder_completion_window(&args.intent, 1).unwrap();
        if page.status != quickthorn_api::FolderWorkStatus::Pending {
            break page;
        }
        std::thread::yield_now();
    };
    assert_eq!(
        page.status,
        quickthorn_api::FolderWorkStatus::Complete,
        "{:?}",
        page.error
    );
    assert_eq!(page.text, args.text);
    let row = page.rows.iter().find(|row| row.name == "src").unwrap();
    assert_eq!(row.destination.target, local("/base/src"));
    assert_eq!(row.destination.alias.as_ref().unwrap().text, "@proj/src/");
    let mut newer = args.clone();
    newer.generation = 2;
    ws.begin_folder_completion(newer).unwrap();
    assert!(matches!(
        ws.folder_completion_window(&args.intent, 1),
        Err(quickthorn_core::CoreError::FolderTargetStale)
    ));
    assert!(matches!(
        ws.begin_folder_completion(args),
        Err(quickthorn_core::CoreError::FolderTargetStale)
    ));
}

#[test]
fn completion_alias_query_preserves_pending_recent_visits() {
    let (mut ws, _, _temp, _) = fixture(vec![aliased("proj", "proj", local("/different"))]);
    ws.navigate(
        quickthorn_api::PaneSide::Left,
        VPath::parse("/base").unwrap(),
    )
    .unwrap();
    while !ws
        .column(quickthorn_api::PaneSide::Left)
        .active()
        .file()
        .unwrap()
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    let context = ws.capture_folder_context(Some(quickthorn_api::PaneSide::Right));
    let menu = |ws: &Workspace| {
        ws.folder_quick_menu(context.clone(), &quickthorn_core::Keymap::default())
            .unwrap()
    };
    let before = menu(&ws);
    ws.folder_search(quickthorn_api::FolderSearchArgs {
        text: "@proj".into(),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        menu(&ws).sections,
        before.sections,
        "alias name observation must not settle a pending recent-folder visit"
    );
    ws.folder_search(quickthorn_api::FolderSearchArgs {
        text: "ordinary".into(),
        ..Default::default()
    })
    .unwrap();
    assert_ne!(
        menu(&ws).sections,
        before.sections,
        "ordinary search still observes completed visits"
    );
}

#[test]
fn completion_query_pair_display_has_both_destinations() {
    let mut pair = aliased("pair", "pair", local("/left"));
    pair.place = quickthorn_api::FavoritePlace::Pair {
        left: local("/left").into(),
        right: local("/right").into(),
    };
    let (ws, _, _temp, _) = fixture(vec![pair]);
    let page = ws
        .folder_search(quickthorn_api::FolderSearchArgs {
            text: "@pair".into(),
            ..Default::default()
        })
        .unwrap();
    let Some(quickthorn_api::FolderEntryObservation::Alias {
        completions: Some(window),
        ..
    }) = page.entry
    else {
        panic!("alias pair observation")
    };
    assert!(window.rows[0].display.contains("/left") && window.rows[0].display.contains("/right"));
}

#[test]
fn completion_remote_child_returns_empty_without_provider_work() {
    let (mut ws, vfs, temp, store) = fixture(Vec::new());
    let connections = quickthorn_core::ConnectionStore::at(temp.path().join("connections.toml"));
    let saved = connections
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Offline".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: "offline.invalid".into(),
            port: 22,
            username: "fixture".into(),
            remote_root: None,
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .unwrap();
    ws.set_connection_store(connections);
    let remote = aliased(
        "remote",
        "server",
        FavoriteTarget::SavedConnection {
            connection_id: saved.id,
            relative_path: "base".into(),
        },
    );
    store
        .mutate(
            None,
            quickthorn_api::FavoriteMutation::Add { record: remote },
        )
        .unwrap();
    ws.attach_hotlist_store(store).unwrap();
    let context = ws.capture_folder_context(None);
    let page = ws
        .begin_folder_completion(quickthorn_api::FolderCompletionArgs {
            dynamic_resolution: None,
            intent: "remote-no-children".into(),
            generation: 1,
            text: "@server/sub".into(),
            context,
            len: 20,
        })
        .unwrap();
    assert_eq!(page.status, quickthorn_api::FolderWorkStatus::Complete);
    assert!(page.rows.is_empty());
    assert_eq!(page.scanned, 0);
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
    assert_eq!(ws.connection_attempts().pending_count(), 0);
}

#[test]
fn grammar_native_alias_split_and_bounded_literal_rest() {
    let parsed = parse_alias_path(OsStr::new("@LÖGS/a//./b/../$HOME/~/*.txt/"))
        .unwrap()
        .unwrap();
    assert_eq!(parsed.alias, "LÖGS");
    assert_eq!(alias_key(&parsed.alias), "lögs");
    assert_eq!(
        parsed.segments,
        ["a", "$HOME", "~", "*.txt"].map(std::ffi::OsString::from)
    );
    assert!(parsed.directory_intent);
    assert!(!parsed.bare);
    for text in ["@logs", "@logs/"] {
        assert!(parse_alias_path(OsStr::new(text)).unwrap().unwrap().bare);
    }
    for text in ["logs", "work @logs", " @logs", "./@eaDir", "/data/@eaDir"] {
        assert!(parse_alias_path(OsStr::new(text)).is_none(), "{text}");
    }
    for (text, reason) in [
        ("@", Reason::Empty),
        ("@/x", Reason::Empty),
        ("@@logs", Reason::ForbiddenCharacter),
        ("@.", Reason::ForbiddenCharacter),
        ("@..", Reason::ForbiddenCharacter),
        ("@has space/x", Reason::ForbiddenCharacter),
        ("@has\u{2003}space", Reason::ForbiddenCharacter),
        ("@logs/../x", Reason::EscapesTarget),
        ("@logs/a/../../x", Reason::EscapesTarget),
    ] {
        let error = parse_alias_path(OsStr::new(text)).unwrap().unwrap_err();
        assert!(
            matches!(error, quickthorn_api::AliasPathError::InvalidAliasPath { reason: got, .. } if got == reason),
            "{text}: {error:?}"
        );
    }
    let long = format!("@{}", "é".repeat(33));
    assert!(matches!(
        parse_alias_path(OsStr::new(&long)).unwrap(),
        Err(quickthorn_api::AliasPathError::InvalidAliasPath {
            reason: Reason::TooLong,
            ..
        })
    ));
    assert!(
        parse_alias_path(OsStr::new(&format!("@{}", "é".repeat(32))))
            .unwrap()
            .is_ok()
    );
    if cfg!(windows) {
        assert_eq!(
            parse_alias_path(OsStr::new("@logs\\a\\b\\"))
                .unwrap()
                .unwrap()
                .segments
                .len(),
            2
        );
    } else {
        assert!(matches!(
            parse_alias_path(OsStr::new("@logs\\x")).unwrap(),
            Err(quickthorn_api::AliasPathError::InvalidAliasPath {
                reason: Reason::UnsupportedSeparator,
                ..
            })
        ));
    }
    assert_eq!(alias_key("İΣß"), "i\u{307}σß");
}

#[test]
fn grammar_discrimination_escape_floor() {
    assert!(matches!(
        parse_alias_path(OsStr::new("@logs/../outside")).unwrap(),
        Err(quickthorn_api::AliasPathError::InvalidAliasPath {
            reason: Reason::EscapesTarget,
            ..
        })
    ));
}

#[test]
fn grammar_discrimination_unicode_key() {
    assert_eq!(alias_key("İÖΣß"), "i\u{307}öσß");
}

#[test]
fn grammar_discrimination_platform_separator() {
    if cfg!(windows) {
        let parsed = parse_alias_path(OsStr::new("@logs\\child\\"))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.alias, "logs");
        assert!(parsed.directory_intent);
        assert_eq!(parsed.segments, vec![std::ffi::OsString::from("child")]);
    } else {
        assert!(matches!(
            parse_alias_path(OsStr::new("@logs\\child")).unwrap(),
            Err(quickthorn_api::AliasPathError::InvalidAliasPath {
                reason: Reason::UnsupportedSeparator,
                ..
            })
        ));
    }
}

#[cfg(windows)]
#[test]
fn grammar_discrimination_native_rest_units() {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let mut input: Vec<u16> = "@logs/".encode_utf16().collect();
    input.push(0xd800);
    let parsed = parse_alias_path(&std::ffi::OsString::from_wide(&input))
        .unwrap()
        .unwrap();
    assert_eq!(
        parsed.segments[0].encode_wide().collect::<Vec<_>>(),
        vec![0xd800]
    );
    let snapshot:FavoriteSnapshot=serde_json::from_value(serde_json::json!({"version":2,"revision":1,"favorite":[aliased("native","logs",local("/base"))]})).unwrap();
    let resolved = quickthorn_core::AliasIndex::new(&snapshot)
        .resolve(&parsed, |_| None)
        .unwrap();
    let target = quickthorn_core::favorite_local_path(&resolved.target).unwrap();
    assert_eq!(
        target.segments()[1]
            .as_os_str()
            .encode_wide()
            .collect::<Vec<_>>(),
        vec![0xd800]
    );
}

#[cfg(unix)]
#[test]
fn grammar_native_rest_preserves_non_utf8() {
    use std::os::unix::ffi::OsStrExt;
    let input = OsStr::from_bytes(b"@logs/\xff/./tail/../");
    let parsed = parse_alias_path(input).unwrap().unwrap();
    assert_eq!(parsed.segments[0].as_bytes(), b"\xff");
    let snapshot:FavoriteSnapshot=serde_json::from_value(serde_json::json!({"version":2,"revision":1,"favorite":[aliased("native","logs",local("/base"))]})).unwrap();
    let resolved = quickthorn_core::AliasIndex::new(&snapshot)
        .resolve(&parsed, |_| None)
        .unwrap();
    let target = quickthorn_core::favorite_local_path(&resolved.target).unwrap();
    assert_eq!(target.segments()[1].as_os_str().as_bytes(), b"\xff");
    assert!(matches!(
        parse_alias_path(OsStr::from_bytes(b"@\xff/x")).unwrap(),
        Err(quickthorn_api::AliasPathError::InvalidAliasPath {
            reason: Reason::ForbiddenCharacter,
            ..
        })
    ));
}
