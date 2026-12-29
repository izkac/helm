use quickthorn_api::{
    FavoritePlaceTarget, FavoriteTarget, FavoritesImportCandidate, FavoritesImportNoteKind as N,
    FavoritesImportOptions, FavoritesImportPlace, FavoritesImportSource as S,
    FavoritesImportStatus as Status, FavoritesImportUnsupportedReason as R,
    FavoritesInterchangeError,
};
use quickthorn_core::favorites_interchange::{
    classify_favorites_source, parse_gtk_bookmarks, parse_quickthorn_favorites,
    parse_total_commander, ImportPlatform, ImportTarget, ParsedFavoriteEntry,
    ParsedFavoritesSource, SafeImportText,
};
use quickthorn_core::{
    ConnectionKind, DynamicResolutionRequest, EnvLookup, FavoriteSnapshot, KnownFolderError,
    KnownFolders, LocalCalendar, LocalDate, LocalDateError, NativeKnownFolder, SavedConnection,
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct Facts {
    environment: Vec<(String, OsString)>,
    calls: Mutex<Vec<String>>,
}
impl EnvLookup for Facts {
    #[allow(clippy::unwrap_used)] // A poisoned fixture call log must fail the test.
    fn var_os(&self, name: &str) -> Option<OsString> {
        self.calls.lock().unwrap().push(name.into());
        self.environment
            .iter()
            .find(|(key, _)| quickthorn_platform::environment::names_equal(key, name))
            .map(|(_, value)| value.clone())
    }
}
impl KnownFolders for Facts {
    #[allow(clippy::unwrap_used)] // A poisoned fixture call log must fail the test.
    fn resolve(&self, folder: NativeKnownFolder) -> Result<PathBuf, KnownFolderError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("folder:{folder:?}"));
        Ok(PathBuf::from(local("home")))
    }
}
impl LocalCalendar for Facts {
    fn snapshot(&self) -> Result<LocalDate, LocalDateError> {
        LocalDate::new(2026, 11, 15)
    }
}
fn local(tail: &str) -> String {
    if cfg!(windows) {
        format!("C:/{tail}")
    } else {
        format!("/{tail}")
    }
}
fn entry(id: &str, target: ImportTarget) -> ParsedFavoriteEntry {
    ParsedFavoriteEntry {
        id: id.into(),
        label: id.into(),
        menus: Arc::from([]),
        primary: Some(target),
        secondary: None,
        alias: None,
        quick_key: None,
        accelerators: vec![],
        notes: vec![],
        status: None,
        reason: None,
    }
}
fn text(id: &str, path: &str) -> ParsedFavoriteEntry {
    entry(id, ImportTarget::Text(SafeImportText::new(path)))
}
fn source(kind: S, entries: Vec<ParsedFavoriteEntry>) -> ParsedFavoritesSource {
    ParsedFavoritesSource {
        source: kind,
        groups: vec![],
        entries,
        reports: vec![],
    }
}
#[derive(Debug)]
struct Observed {
    groups: Vec<String>,
    candidates: Vec<FavoritesImportCandidate>,
}
fn classify(
    parsed: ParsedFavoritesSource,
    store: &FavoriteSnapshot,
    connections: &[SavedConnection],
    variables: BTreeMap<String, String>,
    facts: Arc<Facts>,
    platform: ImportPlatform,
) -> Result<Observed, FavoritesInterchangeError> {
    let mut resolution = DynamicResolutionRequest::new(facts.clone(), facts.clone(), facts);
    let expected = parsed.entries.len();
    let result = classify_favorites_source(
        parsed,
        store,
        connections,
        &FavoritesImportOptions {
            variables,
            ..Default::default()
        },
        platform,
        &mut resolution,
    )?;
    assert_eq!(result.candidates.len(), expected);
    Ok(Observed {
        groups: result.groups,
        candidates: result
            .candidates
            .iter()
            .map(|row| row.observation())
            .collect(),
    })
}
#[allow(clippy::unwrap_used)] // Valid fixture setup; classification failures fail the test.
fn basic(parsed: ParsedFavoritesSource) -> Observed {
    classify(
        parsed,
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap()
}
#[allow(clippy::unwrap_used)] // Fixture paths are native and absolute.
fn exact_local(path: &str) -> FavoriteTarget {
    quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(std::path::Path::new(path)).unwrap(),
    )
}
#[allow(clippy::unwrap_used, clippy::panic)] // A missing or wrong fixture place is a failure.
fn target(candidate: &FavoritesImportCandidate) -> &FavoriteTarget {
    match candidate.place.as_ref().unwrap() {
        FavoritesImportPlace::Folder { target } => &target.target,
        _ => panic!("expected folder"),
    }
}
fn has(candidate: &FavoritesImportCandidate, kind: N) -> bool {
    candidate.notes.iter().any(|note| note.kind == kind)
}
fn connection(id: &str) -> SavedConnection {
    SavedConnection {
        id: id.into(),
        nickname: format!("nickname-{id}"),
        kind: ConnectionKind::Sftp,
        host: "DEV.example".into(),
        port: 22,
        username: "irena".into(),
        remote_root: Some("/var".into()),
        share: None,
        auto_reconnect: false,
        auth: Default::default(),
    }
}

#[test]
fn nested_groups_join_unicode_case_rule_and_preserve_declared_order() {
    let store: FavoriteSnapshot = serde_json::from_value(serde_json::json!({"version":4,"revision":0,"group":[{"id":"saved","name":"wÖrk"}],"favorite":[]})).unwrap();
    let mut nested = text("src", &local("src"));
    nested.menus = Arc::from(["WÖRK".into(), "Client A".into(), "Code".into()]);
    let mut later = text("later", &local("later"));
    later.menus = Arc::from(["Later".into()]);
    let mut first = text("first", &local("first"));
    first.menus = Arc::from(["First".into()]);
    let mut parsed = source(
        S::Quickthorn,
        vec![nested, later, first, text("root", &local("root"))],
    );
    parsed.groups = vec!["First".into(), "WÖRK".into(), "Later".into()];
    let out = classify(
        parsed,
        &store,
        &[],
        BTreeMap::new(),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(out.groups, ["wÖrk", "First", "Later"]);
    assert_eq!(out.candidates[0].group.as_deref(), Some("wÖrk"));
    assert_eq!(out.candidates[0].label, "Client A › Code › src");
    assert!(has(&out.candidates[0], N::FlattenedSubmenu));
    assert_eq!(out.candidates[3].group, None);
}
#[test]
fn prefix_shortening_keeps_own_label_and_skipped_only_groups_are_not_proposed() {
    let mut nested = text("own", &local("src"));
    nested.menus = Arc::from(["Work".into(), "ž".repeat(200)]);
    let mut skipped = text("skip", &local("skip"));
    skipped.menus = Arc::from(["Skipped".into()]);
    skipped.status = Some(Status::SkippedCommand);
    skipped.primary = None;
    let out = basic(source(S::TotalCommander, vec![nested, skipped]));
    let label = &out.candidates[0].label;
    assert!(label.len() <= quickthorn_core::MAX_FAVORITE_NAME_BYTES);
    assert!(label.ends_with(" › own"));
    assert!(label.starts_with('…'));
    assert!(has(&out.candidates[0], N::LabelShortened));
    assert_eq!(out.groups, ["Work"]);
    assert_eq!(out.candidates[1].status, Status::SkippedCommand);
}
#[test]
fn digit_mapping_counts_all_rows_once_and_refuses_several_distinct_digits() {
    let tc = format!("[DirMenu]\nmenu1=-One\nmenu2=&1 first\ncmd2=cd {}\nmenu3=--\nmenu4=-Two\nmenu5=&1 command\ncmd5=cm_Copy\nmenu6=&3 third\ncmd6=cd {}\nmenu7=&4&4 repeat\ncmd7=cd {}\nmenu8=&5&6 several\ncmd8=cd {}\nmenu9=&& &Letter\ncmd9=cd {}\n", local("one"), local("three"), local("repeat"), local("several"), local("letter"));
    let out =
        basic(parse_total_commander(tc.as_bytes(), &FavoritesImportOptions::default()).unwrap());
    assert_eq!(
        out.candidates
            .iter()
            .map(|row| row.quick_key)
            .collect::<Vec<_>>(),
        [None, None, Some(3), Some(4), None, None]
    );
    assert!(has(&out.candidates[0], N::AcceleratorAmbiguous));
    assert!(has(&out.candidates[1], N::AcceleratorAmbiguous));
    assert!(has(&out.candidates[4], N::AcceleratorAmbiguous));
    assert!(has(&out.candidates[2], N::AcceleratorMapped));
    assert_eq!(out.candidates[5].label, "& Letter");
    assert!(has(&out.candidates[5], N::AcceleratorRemoved));
}
#[test]
fn occupied_invalid_and_source_conflicting_aliases_and_slots_are_dropped() {
    let target =
        quickthorn_core::favorite_local_target(&quickthorn_vfs::VPath::from_segments(vec![
            "C".into(),
            "saved".into(),
        ]));
    let mut record = quickthorn_api::FavoriteRecord::folder("saved", "Saved", target);
    record.alias = Some("WÖRK".into());
    record.quick_key = Some(3);
    let store: FavoriteSnapshot = serde_json::from_value(
        serde_json::json!({"version":4,"revision":0,"group":[],"favorite":[record]}),
    )
    .unwrap();
    let mut a = text("a", &local("a"));
    a.alias = Some(SafeImportText::new("wÖrk"));
    a.accelerators = vec!['3'];
    let mut b = text("b", &local("b"));
    b.alias = Some(SafeImportText::new("bad alias"));
    b.quick_key = Some(0);
    let mut c = text("c", &local("c"));
    c.alias = Some(SafeImportText::new("New"));
    c.quick_key = Some(7);
    let mut d = text("d", &local("d"));
    d.alias = Some(SafeImportText::new("new"));
    d.quick_key = Some(7);
    let out = classify(
        source(S::Quickthorn, vec![a, b, c, d]),
        &store,
        &[],
        BTreeMap::new(),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap();
    assert!(has(&out.candidates[0], N::AliasConflict));
    assert!(has(&out.candidates[0], N::QuickKeyOccupied));
    assert!(has(&out.candidates[1], N::AliasInvalid));
    assert!(has(&out.candidates[1], N::QuickKeyInvalid));
    assert_eq!(out.candidates[2].alias.as_deref(), Some("New"));
    assert_eq!(out.candidates[2].quick_key, Some(7));
    assert!(has(&out.candidates[3], N::AliasConflict));
    assert!(has(&out.candidates[3], N::QuickKeyOccupied));
    assert!(out.candidates[0].alias.is_none() && out.candidates[0].quick_key.is_none());
}
#[test]
fn native_percent_variables_are_dynamic_and_unknown_names_are_unresolved() {
    let facts = Arc::new(Facts {
        environment: vec![("ROOT".into(), local("dynamic").into())],
        ..Default::default()
    });
    let input = "%ROOT%/logs";
    let out = classify(
        source(
            S::TotalCommander,
            vec![
                text("dynamic", input),
                text("missing", "%COMMANDER_PATH%/plugins"),
            ],
        ),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        facts.clone(),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(
        target(&out.candidates[0]),
        &FavoriteTarget::Template {
            template: "{env:ROOT}/logs".into()
        }
    );
    assert!(has(&out.candidates[0], N::TemplatePreserved));
    assert_eq!(out.candidates[1].status, Status::UnresolvedVariable);
    assert!(out.candidates[1]
        .notes
        .iter()
        .any(|n| n.kind == N::VariableUnresolved
            && n.detail
                .as_deref()
                .is_some_and(|s| s.contains("COMMANDER_PATH"))));
    assert_eq!(*facts.calls.lock().unwrap(), ["ROOT", "COMMANDER_PATH"]);
}
#[test]
fn overrides_are_fixed_once_with_escaped_braces_and_remaining_dynamic_references() {
    let root = local("fixed/{yyyy}/%OTHER%");
    let facts = Arc::new(Facts {
        environment: vec![("LEAF".into(), "live".into())],
        ..Default::default()
    });
    let vars = BTreeMap::from([("ROOT".into(), root.clone())]);
    let out = classify(
        source(
            S::TotalCommander,
            vec![
                text("fixed", "%ROOT%/plugins"),
                text("mixed", "%ROOT%/%LEAF%"),
            ],
        ),
        &FavoriteSnapshot::default(),
        &[],
        vars,
        facts.clone(),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(
        target(&out.candidates[0]),
        &exact_local(&format!("{root}/plugins"))
    );
    assert_eq!(
        target(&out.candidates[1]),
        &FavoriteTarget::Template {
            template: format!(
                "{}/{{env:LEAF}}",
                root.replace('{', "{{").replace('}', "}}")
            )
        }
    );
    assert!(has(&out.candidates[0], N::VariableExpanded));
    assert!(has(&out.candidates[1], N::TemplatePreserved));
    assert_eq!(*facts.calls.lock().unwrap(), ["LEAF"]);
}
#[test]
fn canonical_portable_tokens_keep_grammar_and_receive_the_same_fixed_env_overrides() {
    let literal = local("fixed/{yyyy}/%OTHER%");
    let template = "{env:ROOT}/{yyyy}/{env:LEAF}";
    let parsed=parse_quickthorn_favorites(format!("format='quickthorn-favorites'\nversion=1\n[[favorite]]\nlabel='Calendar'\ntarget={{kind='template',template='{template}'}}\n").as_bytes()).unwrap();
    let facts = Arc::new(Facts {
        environment: vec![("LEAF".into(), "tail".into())],
        ..Default::default()
    });
    let out = classify(
        parsed,
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::from([("ROOT".into(), literal.clone())]),
        facts.clone(),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(
        target(&out.candidates[0]),
        &FavoriteTarget::Template {
            template: format!(
                "{}/{{yyyy}}/{{env:LEAF}}",
                literal.replace('{', "{{").replace('}', "}}")
            )
        }
    );
    assert_eq!(*facts.calls.lock().unwrap(), ["LEAF"]);
}
#[test]
fn pair_targets_preserve_both_sides_and_fail_honestly_when_either_side_is_invalid() {
    let mut pair = text("pair", &local("left"));
    pair.secondary = Some(ImportTarget::Text(SafeImportText::new(&local("right"))));
    let mut invalid = text("invalid", &local("left"));
    invalid.secondary = Some(ImportTarget::Text(SafeImportText::new("relative")));
    let out = basic(source(S::DoubleCommander, vec![pair, invalid]));
    let FavoritesImportPlace::Pair { left, right } = out.candidates[0].place.as_ref().unwrap()
    else {
        panic!("pair dropped")
    };
    assert_eq!(left.target, exact_local(&local("left")));
    assert_eq!(right.target, exact_local(&local("right")));
    assert_eq!(out.candidates[1].status, Status::Unsupported);
    assert!(out.candidates[1].place.is_none());
}
#[test]
fn remote_uri_uses_exact_endpoint_and_rebases_only_inside_saved_sftp_root() {
    let parsed=parse_gtk_bookmarks(b"sftp://irena@dev.example/var/log Logs\nsftp://irena@dev.example/outside Outside\nsftp://other@dev.example/var/log Other\n").unwrap();
    let saved = connection("right");
    let mut wrong = connection("wrong-port");
    wrong.port = 23;
    let out = classify(
        parsed,
        &FavoriteSnapshot::default(),
        &[wrong, saved],
        BTreeMap::new(),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(
        target(&out.candidates[0]),
        &FavoriteTarget::SavedConnection {
            connection_id: "right".into(),
            relative_path: "log".into()
        }
    );
    assert_eq!(out.candidates[1].status, Status::Unsupported);
    assert_eq!(out.candidates[1].reason, Some(R::InvalidTarget));
    assert_eq!(out.candidates[2].status, Status::RemoteWithoutConnection);
}
#[test]
fn remote_ambiguity_lists_all_ids_and_portable_path_is_already_provider_relative() {
    let first = connection("a");
    let mut second = connection("b");
    second.remote_root = Some("/".into());
    let parsed = parse_gtk_bookmarks(b"sftp://irena@DEV.EXAMPLE:22/var/log Logs\n").unwrap();
    let out = classify(
        parsed,
        &FavoriteSnapshot::default(),
        &[first.clone(), second],
        BTreeMap::new(),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(out.candidates[0].status, Status::AmbiguousConnection);
    assert_eq!(out.candidates[0].matching_connection_count, 2);
    assert!(!out.candidates[0].selectable);
    let parsed=parse_quickthorn_favorites(b"format='quickthorn-favorites'\nversion=1\n[[favorite]]\nlabel='Remote'\ntarget={kind='remote',path='log',connection={kind='sftp',host='dev.example',port=22,user='irena'}}\n").unwrap();
    let out = classify(
        parsed,
        &FavoriteSnapshot::default(),
        &[first],
        BTreeMap::new(),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(
        target(&out.candidates[0]),
        &FavoriteTarget::SavedConnection {
            connection_id: "a".into(),
            relative_path: "log".into()
        }
    );
}
#[test]
fn unc_is_remote_only_on_non_windows_and_windows_unc_stays_unsupported() {
    let smb = SavedConnection {
        id: "share".into(),
        nickname: "NAS".into(),
        kind: ConnectionKind::Smb,
        host: "NAS".into(),
        port: 0,
        username: String::new(),
        remote_root: None,
        share: Some("public".into()),
        auto_reconnect: false,
        auth: Default::default(),
    };
    for path in [r"\\nas\public\folder", "file://nas/public/folder"] {
        let out = classify(
            source(S::TotalCommander, vec![text("unc", path)]),
            &FavoriteSnapshot::default(),
            std::slice::from_ref(&smb),
            BTreeMap::new(),
            Arc::new(Facts::default()),
            ImportPlatform::Unix,
        )
        .unwrap();
        assert_eq!(
            target(&out.candidates[0]),
            &FavoriteTarget::SavedConnection {
                connection_id: smb.id.clone(),
                relative_path: "folder".into()
            }
        );
        let out = classify(
            source(S::TotalCommander, vec![text("unc", path)]),
            &FavoriteSnapshot::default(),
            std::slice::from_ref(&smb),
            BTreeMap::new(),
            Arc::new(Facts::default()),
            ImportPlatform::Windows,
        )
        .unwrap();
        assert_eq!(out.candidates[0].status, Status::Unsupported);
        assert_eq!(out.candidates[0].reason, Some(R::UncRoutingUnavailable));
        assert!(out.candidates[0].place.is_none());
    }
    let out = classify(
        source(S::TotalCommander, vec![text("drive", r"C:\foreign")]),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        Arc::new(Facts::default()),
        ImportPlatform::Unix,
    )
    .unwrap();
    assert_eq!(out.candidates[0].reason, Some(R::ForeignPlatform));
}
#[test]
fn literal_paths_and_filesystem_templates_do_not_expand_or_inspect_targets() {
    let facts = Arc::new(Facts::default());
    let literal = local("%NAME%/{yyyy}");
    let mut newest = entry(
        "newest",
        ImportTarget::Typed(FavoritePlaceTarget::from(FavoriteTarget::Template {
            template: format!("{}/{{newest:build*}}", local("out")),
        })),
    );
    newest.secondary = Some(ImportTarget::Typed(FavoritePlaceTarget::from(
        FavoriteTarget::Template {
            template: "{repo}/src".into(),
        },
    )));
    let out = classify(
        source(S::Gtk, vec![text("literal", &literal), newest]),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        facts.clone(),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(target(&out.candidates[0]), &exact_local(&literal));
    assert!(matches!(
        out.candidates[1].place,
        Some(FavoritesImportPlace::Pair { .. })
    ));
    assert!(out.candidates[1].selectable);
    assert!(has(&out.candidates[1], N::TemplatePreserved));
    assert!(facts.calls.lock().unwrap().is_empty());
}
#[cfg(windows)]
#[test]
fn native_quick_access_retains_unpaired_utf16_without_lossy_reconstruction() {
    use std::os::windows::ffi::OsStringExt;
    let units: Vec<u16> = "C:/native/".encode_utf16().chain([0xd800]).collect();
    let native = PathBuf::from(OsString::from_wide(&units));
    let out = basic(source(
        S::Explorer,
        vec![entry("native", ImportTarget::Native(native))],
    ));
    let exact = quickthorn_core::favorite_local_path(target(&out.candidates[0])).unwrap();
    assert_eq!(
        exact.segments().last().unwrap().as_os_str(),
        OsString::from_wide(&[0xd800])
    );
    assert_eq!(out.candidates[0].status, Status::New);
}
#[test]
fn override_validation_rejects_excess_and_credentials_without_echoing_values() {
    let parsed = source(S::TotalCommander, vec![text("x", &local("x"))]);
    let mut vars = BTreeMap::new();
    for n in 0..=quickthorn_api::FAVORITES_IMPORT_MAX_VARIABLES {
        vars.insert(format!("NAME{n}"), "safe".into());
    }
    let error = classify(
        parsed.clone(),
        &FavoriteSnapshot::default(),
        &[],
        vars,
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap_err();
    assert_eq!(
        error,
        FavoritesInterchangeError::LimitExceeded {
            bound: quickthorn_api::FavoritesImportBound::Variables,
            limit: quickthorn_api::FAVORITES_IMPORT_MAX_VARIABLES as u64
        }
    );
    let secret = "needle-private";
    let error = classify(
        parsed,
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::from([("ROOT".into(), format!("sftp://user:{secret}@host/"))]),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap_err();
    assert!(!format!("{error:?}").contains(secret));
}

#[test]
fn repeated_ambiguous_endpoints_share_the_complete_id_set_until_observation() {
    let parsed = parse_gtk_bookmarks(
        b"sftp://irena@dev.example/var/a A\nsftp://irena@DEV.EXAMPLE/var/b B\n",
    )
    .unwrap();
    let saved = vec![connection("a"), connection("b"), connection("c")];
    let expected: Vec<_> = saved
        .iter()
        .map(|connection| connection.id.clone())
        .collect();
    let facts = Arc::new(Facts::default());
    let mut resolution = DynamicResolutionRequest::new(facts.clone(), facts.clone(), facts);
    let out = classify_favorites_source(
        parsed,
        &FavoriteSnapshot::default(),
        &saved,
        &FavoritesImportOptions::default(),
        ImportPlatform::current(),
        &mut resolution,
    )
    .unwrap();
    assert_eq!(out.candidates[0].matching_connection_ids(), expected);
    assert_eq!(
        out.candidates[0].matching_connection_ids().as_ptr(),
        out.candidates[1].matching_connection_ids().as_ptr()
    );
    for row in &out.candidates {
        assert_eq!(
            row.observation().matching_connection_count,
            expected.len() as u64
        );
    }
}

#[test]
fn sensitive_environment_references_are_rejected_before_lookup_or_observation() {
    let secret = "needle-environment-secret";
    let names = ["PASSWORD", "TOKEN", "SERVICE_ACCESS_TOKEN"];
    let facts = Arc::new(Facts {
        environment: names
            .iter()
            .map(|name| ((*name).into(), local(secret).into()))
            .collect(),
        ..Default::default()
    });
    let mut entries = Vec::new();
    for name in names {
        entries.push(text(name, &format!("%{name}%/folder")));
        entries.push(entry(
            &format!("canonical-{name}"),
            ImportTarget::Typed(
                FavoriteTarget::Template {
                    template: format!("{{env:{name}}}/folder"),
                }
                .into(),
            ),
        ));
    }
    let out = classify(
        source(S::TotalCommander, entries),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        facts.clone(),
        ImportPlatform::current(),
    )
    .unwrap();
    for candidate in &out.candidates {
        assert_eq!(candidate.status, Status::Unsupported);
        assert_eq!(candidate.reason, Some(R::Credentials));
    }
    assert!(facts.calls.lock().unwrap().is_empty());
    assert!(!format!("{out:?}").contains(secret));
}

#[test]
fn non_windows_unc_native_components_are_literal_and_uri_percent_bytes_decode_once() {
    let smb = SavedConnection {
        id: "smb".into(),
        nickname: "share".into(),
        kind: ConnectionKind::Smb,
        host: "server".into(),
        port: 0,
        username: String::new(),
        remote_root: None,
        share: Some("public".into()),
        auto_reconnect: false,
        auth: Default::default(),
    };
    let native = r"\\server\public\ž names\100% complete";
    let uri = "file://server/public/%C5%BE%20names/%25OTHER%25";
    let out = classify(
        source(
            S::TotalCommander,
            vec![text("native", native), text("uri", uri)],
        ),
        &FavoriteSnapshot::default(),
        &[smb],
        BTreeMap::new(),
        Arc::new(Facts::default()),
        ImportPlatform::Unix,
    )
    .unwrap();
    for (candidate, path) in out
        .candidates
        .iter()
        .zip(["ž names/100% complete", "ž names/%OTHER%"])
    {
        assert_eq!(
            target(candidate),
            &FavoriteTarget::SavedConnection {
                connection_id: "smb".into(),
                relative_path: path.into()
            }
        );
    }
}

#[test]
fn unsupported_native_reference_expands_once_and_supported_references_stay_dynamic() {
    let name = "N".repeat(129);
    assert!(quickthorn_core::parse_dynamic_template(
        &format!("{{env:{name}}}"),
        quickthorn_core::TemplateScope::Local
    )
    .is_err());
    let facts = Arc::new(Facts {
        environment: vec![
            (name.clone(), local("%OTHER%/{yyyy}").into()),
            ("LEAF".into(), "tail".into()),
        ],
        ..Default::default()
    });
    let out = classify(
        source(
            S::TotalCommander,
            vec![text("fallback", &format!("%{name}%/%LEAF%"))],
        ),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        facts.clone(),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(
        target(&out.candidates[0]),
        &FavoriteTarget::Template {
            template: format!("{}/{{env:LEAF}}", escape_literal(&local("%OTHER%/{yyyy}")))
        }
    );
    assert!(has(&out.candidates[0], N::VariableExpanded));
    assert_eq!(*facts.calls.lock().unwrap(), [name, "LEAF".into()]);
}
fn escape_literal(value: &str) -> String {
    value.replace('{', "{{").replace('}', "}}")
}

#[test]
fn fully_fixed_long_path_is_literal() {
    let fragment = std::iter::repeat_n("segment", 600)
        .collect::<Vec<_>>()
        .join("/");
    let root = local("root");
    let path = format!("{root}/{fragment}/tail");
    let native = text("long", &format!("%ROOT%/{fragment}/tail"));
    let out = classify(
        source(S::TotalCommander, vec![native]),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::from([("ROOT".into(), root)]),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(out.candidates[0].status, Status::New);
    assert_eq!(target(&out.candidates[0]), &exact_local(&path));
}
#[test]
fn portable_literal_template_keeps_its_typed_identity() {
    let literal_template = format!("{}/{{{{literal}}}}", local("template"));
    let portable = entry(
        "portable",
        ImportTarget::Typed(
            FavoriteTarget::Template {
                template: literal_template.clone(),
            }
            .into(),
        ),
    );
    let out = classify(
        source(S::Quickthorn, vec![portable]),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(
        target(&out.candidates[0]),
        &FavoriteTarget::Template {
            template: literal_template
        }
    );
}

#[test]
fn native_reference_token_limit_keeps_first_supported_tokens_and_fixes_only_overflow() {
    let leaf_count = 32;
    let input = format!(
        "%BASE%/{}",
        std::iter::repeat_n("%LEAF%", leaf_count)
            .collect::<Vec<_>>()
            .join("/")
    );
    let fixed = "part%OTHER%";
    let facts = Arc::new(Facts {
        environment: vec![
            ("BASE".into(), local("base").into()),
            ("LEAF".into(), fixed.into()),
        ],
        ..Default::default()
    });
    let out = classify(
        source(S::TotalCommander, vec![text("overflow", &input)]),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        facts.clone(),
        ImportPlatform::current(),
    )
    .unwrap();
    let expected = format!(
        "{{env:BASE}}/{}/{fixed}",
        std::iter::repeat_n("{env:LEAF}", leaf_count - 1)
            .collect::<Vec<_>>()
            .join("/")
    );
    assert_eq!(
        target(&out.candidates[0]),
        &FavoriteTarget::Template { template: expected }
    );
    assert_eq!(*facts.calls.lock().unwrap(), ["BASE", "LEAF"]);
    assert!(has(&out.candidates[0], N::VariableExpanded));
}

#[test]
fn native_template_exceeding_f6_byte_budget_expands_once_to_a_literal() {
    let tail = std::iter::repeat_n("segment", 600)
        .collect::<Vec<_>>()
        .join("/");
    let input = format!("%ROOT%/{tail}/%LEAF%");
    let root = local("base");
    let leaf = "%OTHER%";
    let facts = Arc::new(Facts {
        environment: vec![
            ("ROOT".into(), root.clone().into()),
            ("LEAF".into(), leaf.into()),
        ],
        ..Default::default()
    });
    let out = classify(
        source(S::TotalCommander, vec![text("long-template", &input)]),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        facts.clone(),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(
        target(&out.candidates[0]),
        &exact_local(&format!("{root}/{tail}/{leaf}"))
    );
    assert_eq!(*facts.calls.lock().unwrap(), ["ROOT", "LEAF"]);
    assert!(has(&out.candidates[0], N::VariableExpanded));
}

#[cfg(windows)]
#[test]
fn non_unicode_fallback_native_value_preserves_exact_units_and_fixes_remaining_refs() {
    use std::os::windows::ffi::OsStringExt;
    let name = "N".repeat(129);
    let root = OsString::from_wide(
        &"C:/native/"
            .encode_utf16()
            .chain([0xd800])
            .collect::<Vec<_>>(),
    );
    let mut expected = PathBuf::from(&root);
    expected.push("tail%OTHER%");
    let facts = Arc::new(Facts {
        environment: vec![(name.clone(), root), ("LEAF".into(), "tail%OTHER%".into())],
        ..Default::default()
    });
    let out = classify(
        source(
            S::TotalCommander,
            vec![text("native-value", &format!("%{name}%/%LEAF%"))],
        ),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        facts.clone(),
        ImportPlatform::current(),
    )
    .unwrap();
    let exact = quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&expected).unwrap(),
    );
    assert_eq!(target(&out.candidates[0]), &exact);
    assert_eq!(*facts.calls.lock().unwrap(), [name, "LEAF".into()]);
}

#[test]
fn foreign_windows_drive_with_native_references_is_refused_before_environment_lookup() {
    let facts = Arc::new(Facts {
        environment: vec![("LEAF".into(), "folder".into())],
        ..Default::default()
    });
    let out = classify(
        source(S::TotalCommander, vec![text("foreign", r"C:\%LEAF%\logs")]),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        facts.clone(),
        ImportPlatform::Unix,
    )
    .unwrap();
    assert_eq!(out.candidates[0].reason, Some(R::ForeignPlatform));
    assert_eq!(out.candidates[0].status, Status::Unsupported);
    assert!(facts.calls.lock().unwrap().is_empty());
}

#[test]
fn bulk_native_unicode_references_share_one_snapshot_per_native_name() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Default)]
    struct BulkFacts {
        calls: Mutex<BTreeMap<String, usize>>,
        dates: AtomicUsize,
        folders: AtomicUsize,
    }
    impl EnvLookup for BulkFacts {
        #[allow(clippy::unwrap_used)] // A poisoned fixture call log must fail this test.
        fn var_os(&self, name: &str) -> Option<OsString> {
            *self.calls.lock().unwrap().entry(name.into()).or_default() += 1;
            Some(local("bulk").into())
        }
    }
    impl KnownFolders for BulkFacts {
        fn resolve(&self, folder: NativeKnownFolder) -> Result<PathBuf, KnownFolderError> {
            self.folders.fetch_add(1, Ordering::Relaxed);
            Err(KnownFolderError::Unavailable { folder })
        }
    }
    impl LocalCalendar for BulkFacts {
        fn snapshot(&self) -> Result<LocalDate, LocalDateError> {
            self.dates.fetch_add(1, Ordering::Relaxed);
            LocalDate::new(2026, 11, 15)
        }
    }
    let names: Vec<_> = (0..quickthorn_api::FAVORITES_IMPORT_MAX_CANDIDATES / 2)
        .map(|n| format!("BULK_ü_{n:05}"))
        .collect();
    let entries: Vec<_> = names
        .iter()
        .chain(names.iter())
        .enumerate()
        .map(|(position, name)| {
            let name = if position >= names.len() {
                name.to_uppercase()
            } else {
                name.clone()
            };
            text(&format!("bulk-{position}"), &format!("%{name}%/tail"))
        })
        .collect();
    let expected_rows = entries.len();
    let expected_names = if cfg!(windows) {
        names.len()
    } else {
        expected_rows
    };
    let facts = Arc::new(BulkFacts::default());
    let mut resolution = DynamicResolutionRequest::new(facts.clone(), facts.clone(), facts.clone());
    let out = classify_favorites_source(
        source(S::TotalCommander, entries),
        &FavoriteSnapshot::default(),
        &[],
        &FavoritesImportOptions::default(),
        ImportPlatform::current(),
        &mut resolution,
    )
    .unwrap();
    assert_eq!(out.candidates.len(), expected_rows);
    assert!(out
        .candidates
        .iter()
        .all(|row| row.observation().status == Status::New));
    let calls = facts.calls.lock().unwrap();
    assert_eq!(calls.len(), expected_names);
    assert!(calls.values().all(|count| *count == 1));
    assert_eq!(facts.dates.load(Ordering::Relaxed), 1);
    assert_eq!(facts.folders.load(Ordering::Relaxed), 0);
}

#[test]
fn dense_pair_variable_observations_keep_alias_and_slot_drop_reasons_within_note_bound() {
    let mut saved =
        quickthorn_api::FavoriteRecord::folder("saved", "Saved", exact_local(&local("saved")));
    saved.alias = Some("occupied".into());
    saved.quick_key = Some(3);
    let store: FavoriteSnapshot = serde_json::from_value(
        serde_json::json!({"version":4,"revision":0,"group":[],"favorite":[saved]}),
    )
    .unwrap();
    let path = format!(
        "%ROOT%/{}",
        std::iter::repeat_n("%LEAF%", 70)
            .collect::<Vec<_>>()
            .join("/")
    );
    let mut entries = Vec::new();
    for (id, alias) in [("invalid", "bad alias"), ("conflict", "OCCUPIED")] {
        let mut row = text(id, &path);
        row.secondary = Some(ImportTarget::Text(SafeImportText::new(&path)));
        row.alias = Some(SafeImportText::new(alias));
        row.quick_key = Some(3);
        entries.push(row);
    }
    let out = classify(
        source(S::TotalCommander, entries),
        &store,
        &[],
        BTreeMap::from([
            ("ROOT".into(), local("fixed")),
            ("LEAF".into(), "leaf".into()),
        ]),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap();
    for (row, alias_note) in out
        .candidates
        .iter()
        .zip([N::AliasInvalid, N::AliasConflict])
    {
        assert!(has(row, alias_note));
        assert!(has(row, N::QuickKeyOccupied));
        assert!(row.notes.len() <= 64);
        assert!(matches!(row.place, Some(FavoritesImportPlace::Pair { .. })));
        let observations: Vec<_> = row
            .notes
            .iter()
            .filter(|note| note.kind == N::VariableExpanded)
            .collect();
        assert!(!observations.is_empty());
        assert!(observations.iter().all(|note| note
            .detail
            .as_ref()
            .is_some_and(|detail| detail.contains("original:")
                && detail.contains("resolved:")
                && detail.len() <= 1024)));
    }
}

#[test]
fn credential_environment_facts_redact_entire_rows_including_earlier_pair_observations() {
    let secret = "needle-row-password";
    let numeric = "\n\t"
        .chars()
        .filter(|character| character.is_control())
        .count()
        .to_string();
    let mut entries = vec![text("sensitive", "%PASSWORD%/folder")];
    let mut pair = text("pair", "%SAFE%/first");
    pair.secondary = Some(ImportTarget::Text(SafeImportText::new("%PASSWORD%/second")));
    entries.push(pair);
    for entry in &mut entries {
        entry.label = secret.into();
        entry.menus = Arc::from([secret.into()]);
        entry.alias = Some(SafeImportText::new(secret));
        entry.notes.push(quickthorn_api::FavoritesImportNote {
            kind: N::ControlsRemoved,
            detail: Some(numeric.clone()),
        });
    }
    let facts = Arc::new(Facts {
        environment: vec![("SAFE".into(), local(secret).into())],
        ..Default::default()
    });
    let out = classify(
        source(S::TotalCommander, entries),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        facts,
        ImportPlatform::current(),
    )
    .unwrap();
    for row in &out.candidates {
        assert_eq!(row.status, Status::Unsupported);
        assert_eq!(row.reason, Some(R::Credentials));
        assert_eq!(row.label, "Imported folder");
        assert!(row.group.is_none() && row.alias.is_none() && row.place.is_none());
        assert!(row.notes.iter().any(
            |note| note.kind == N::ControlsRemoved && note.detail.as_deref() == Some(&numeric)
        ));
    }
    assert!(!format!("{out:?}").contains(secret));
    assert!(!out.groups.iter().any(|group| group.contains(secret)));
}

#[test]
fn neutral_and_fallback_environment_values_are_screened_before_native_fragment_validation() {
    let secret = "needle-neutral-secret";
    let long = "N".repeat(129);
    let mut entries = vec![
        text("neutral", "%ROOT%/folder"),
        text("fallback", &format!("%{long}%/folder")),
    ];
    for row in &mut entries {
        row.label = secret.into();
        row.menus = Arc::from([secret.into()]);
    }
    let facts = Arc::new(Facts {
        environment: vec![
            ("ROOT".into(), format!("sftp://user:{secret}@host/").into()),
            (long, format!("sftp://user:{secret}@host/").into()),
        ],
        ..Default::default()
    });
    let out = classify(
        source(S::TotalCommander, entries),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        facts,
        ImportPlatform::current(),
    )
    .unwrap();
    for row in &out.candidates {
        assert_eq!(row.reason, Some(R::Credentials));
        assert_eq!(row.label, "Imported folder");
        assert!(row.group.is_none() && row.place.is_none());
    }
    assert!(!format!("{out:?}").contains(secret));
}

#[cfg(windows)]
#[test]
fn windows_unc_native_and_gtk_authority_targets_have_precise_unavailable_reason() {
    let native = [r"\\server\public\folder", r"\\?\UNC\server\public\folder"];
    for path in native {
        let out = basic(source(
            S::Explorer,
            vec![entry(
                "unc-native",
                ImportTarget::Native(PathBuf::from(path)),
            )],
        ));
        assert_eq!(out.candidates[0].reason, Some(R::UncRoutingUnavailable));
        assert_eq!(out.candidates[0].status, Status::Unsupported);
        assert!(out.candidates[0].place.is_none());
    }
    let out = basic(parse_gtk_bookmarks(b"file://server/public/folder Folder\n").unwrap());
    assert_eq!(out.candidates[0].reason, Some(R::UncRoutingUnavailable));
    assert_eq!(out.candidates[0].status, Status::Unsupported);
    assert!(out.candidates[0].place.is_none());
    let portable = b"format='quickthorn-favorites'\nversion=1\n[[favorite]]\nlabel='UNC'\ntarget={kind='local',path='\\\\server\\public\\folder'}\n";
    let out = basic(parse_quickthorn_favorites(portable).unwrap());
    assert_eq!(out.candidates[0].reason, Some(R::UncRoutingUnavailable));
    assert_eq!(out.candidates[0].status, Status::Unsupported);
}

#[cfg(not(windows))]
#[test]
fn portable_unc_reader_keeps_view_and_matches_provider_relative_smb_path() {
    let portable="format='quickthorn-favorites'\nversion=1\n[[favorite]]\nlabel='UNC'\ntarget={kind='local',path='\\\\server\\public\\ž names\\%OTHER%',view={filter='*.rs'}}\n";
    let saved = SavedConnection {
        id: "share".into(),
        nickname: "public".into(),
        kind: ConnectionKind::Smb,
        host: "SERVER".into(),
        port: 0,
        username: String::new(),
        remote_root: None,
        share: Some("public".into()),
        auto_reconnect: false,
        auth: Default::default(),
    };
    let out = classify(
        parse_quickthorn_favorites(portable.as_bytes()).unwrap(),
        &FavoriteSnapshot::default(),
        &[saved],
        BTreeMap::new(),
        Arc::new(Facts::default()),
        ImportPlatform::Unix,
    )
    .unwrap();
    assert_eq!(
        target(&out.candidates[0]),
        &FavoriteTarget::SavedConnection {
            connection_id: "share".into(),
            relative_path: "ž names/%OTHER%".into()
        }
    );
    let FavoritesImportPlace::Folder { target } = out.candidates[0].place.as_ref().unwrap() else {
        panic!("folder expected")
    };
    assert_eq!(
        target.view.as_ref().and_then(|view| view.filter.as_deref()),
        Some("*.rs")
    );
}

fn remote_document(templates: &[&str]) -> Vec<u8> {
    let mut text = "format='quickthorn-favorites'\nversion=1\n".to_owned();
    for (position, template) in templates.iter().enumerate() {
        text.push_str(&format!("[[favorite]]\nlabel='remote-{position}'\ntarget={{kind='remote_template',template='{template}',connection={{kind='sftp',host='dev.example',port=22,user='irena'}},view={{filter='*.log'}}}}\n"));
    }
    text.into_bytes()
}

#[test]
fn remote_template_overrides_fix_env_fragments_and_keep_date_tokens_connection_and_view() {
    let fragment = "logs/{yyyy}/%OTHER%";
    let parsed =
        parse_quickthorn_favorites(&remote_document(&["{env:ROOT}/plain", "{env:ROOT}/{yyyy}"]))
            .unwrap();
    let out = classify(
        parsed,
        &FavoriteSnapshot::default(),
        &[connection("saved")],
        BTreeMap::from([("ROOT".into(), fragment.into())]),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(
        target(&out.candidates[0]),
        &FavoriteTarget::SavedConnection {
            connection_id: "saved".into(),
            relative_path: format!("{fragment}/plain")
        }
    );
    assert_eq!(
        target(&out.candidates[1]),
        &FavoriteTarget::RemoteTemplate {
            connection_id: "saved".into(),
            template: format!("{}/{{yyyy}}", escape_literal(fragment))
        }
    );
    for row in &out.candidates {
        let FavoritesImportPlace::Folder { target } = row.place.as_ref().unwrap() else {
            panic!("folder expected")
        };
        assert_eq!(
            target.view.as_ref().and_then(|view| view.filter.as_deref()),
            Some("*.log")
        );
        assert!(has(row, N::VariableExpanded));
    }
}

#[test]
fn remote_env_fallback_is_fixed_once_and_unknown_template_tokens_remain_unsupported() {
    let fragment = "logs/%OTHER%/{yyyy}";
    let parsed = parse_quickthorn_favorites(&remote_document(&[
        "{env:LEAF}/{yyyy}",
        "{env:MISSING}/x",
        "{env:LEAF}/{unknown}",
    ]))
    .unwrap();
    let facts = Arc::new(Facts {
        environment: vec![
            ("LEAF".into(), fragment.into()),
            ("OTHER".into(), "never-read".into()),
        ],
        ..Default::default()
    });
    let out = classify(
        parsed,
        &FavoriteSnapshot::default(),
        &[connection("saved")],
        BTreeMap::new(),
        facts.clone(),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(
        target(&out.candidates[0]),
        &FavoriteTarget::RemoteTemplate {
            connection_id: "saved".into(),
            template: format!("{}/{{yyyy}}", escape_literal(fragment))
        }
    );
    assert_eq!(out.candidates[1].status, Status::UnresolvedVariable);
    assert_eq!(out.candidates[2].status, Status::Unsupported);
    assert_eq!(*facts.calls.lock().unwrap(), ["LEAF", "MISSING"]);
    assert!(quickthorn_core::parse_dynamic_template(
        "{env:LEAF}",
        quickthorn_core::TemplateScope::Remote
    )
    .is_err());
}

fn smb_connection() -> SavedConnection {
    SavedConnection {
        id: "share".into(),
        nickname: "public".into(),
        kind: ConnectionKind::Smb,
        host: "SERVER".into(),
        port: 0,
        username: String::new(),
        remote_root: None,
        share: Some("public".into()),
        auto_reconnect: false,
        auth: Default::default(),
    }
}

#[test]
fn native_unc_variables_and_fixed_root_override_match_smb_without_recursive_tokens() {
    let rows = vec![
        text("components", r"\\%HOST%\%SHARE%\%LEAF%"),
        text("root", r"%ROOT%\tail"),
    ];
    let variables = BTreeMap::from([
        ("HOST".into(), "server".into()),
        ("SHARE".into(), "public".into()),
        ("LEAF".into(), "ž {yyyy} %OTHER%".into()),
        ("ROOT".into(), r"\\server\public\%OTHER%".into()),
    ]);
    let facts = Arc::new(Facts {
        environment: vec![("OTHER".into(), "never-read".into())],
        ..Default::default()
    });
    let out = classify(
        source(S::TotalCommander, rows),
        &FavoriteSnapshot::default(),
        &[smb_connection()],
        variables,
        facts.clone(),
        ImportPlatform::Unix,
    )
    .unwrap();
    for (row, path) in out
        .candidates
        .iter()
        .zip(["ž {yyyy} %OTHER%", "%OTHER%/tail"])
    {
        assert_eq!(
            target(row),
            &FavoriteTarget::SavedConnection {
                connection_id: "share".into(),
                relative_path: path.into()
            }
        );
        assert!(has(row, N::VariableExpanded));
    }
    assert!(facts.calls.lock().unwrap().is_empty());
}

#[test]
fn native_unc_environment_root_and_long_named_override_keep_exact_saved_identity() {
    let long = "LONG_".repeat(30);
    let rows = vec![
        text("environment", r"%REMOTE_ROOT%\data\%LEAF%"),
        text("override", &format!("%{long}%/tail")),
    ];
    let facts = Arc::new(Facts {
        environment: vec![
            ("REMOTE_ROOT".into(), r"\\server\public".into()),
            ("LEAF".into(), "%OTHER%".into()),
            ("OTHER".into(), "never-read".into()),
        ],
        ..Default::default()
    });
    let out = classify(
        source(S::DoubleCommander, rows),
        &FavoriteSnapshot::default(),
        &[smb_connection()],
        BTreeMap::from([(long, r"\\server\public\fixed".into())]),
        facts.clone(),
        ImportPlatform::Unix,
    )
    .unwrap();
    for (row, path) in out.candidates.iter().zip(["data/%OTHER%", "fixed/tail"]) {
        assert_eq!(
            target(row),
            &FavoriteTarget::SavedConnection {
                connection_id: "share".into(),
                relative_path: path.into()
            }
        );
    }
    assert_eq!(*facts.calls.lock().unwrap(), ["REMOTE_ROOT", "LEAF"]);
}

#[test]
fn api_key_native_name_families_are_rejected_without_lookup_and_keep_unrelated_names() {
    let secret = "sk-private-fixture";
    let sensitive = ["API_KEY", "apikey", "OPENAI_API_KEY"];
    let facts = Arc::new(Facts {
        environment: sensitive
            .iter()
            .map(|name| ((*name).into(), secret.into()))
            .chain([("APIKEYRING".into(), "public".into())])
            .collect(),
        ..Default::default()
    });
    let rows = sensitive
        .iter()
        .map(|name| text(name, &format!("{}/%{name}%", local("base"))))
        .chain([text(
            "unrelated",
            &format!("{}/%APIKEYRING%", local("base")),
        )])
        .collect();
    let out = classify(
        source(S::TotalCommander, rows),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        facts.clone(),
        ImportPlatform::current(),
    )
    .unwrap();
    for row in out.candidates.iter().take(sensitive.len()) {
        assert_eq!(row.reason, Some(R::Credentials));
    }
    assert_eq!(out.candidates.last().unwrap().status, Status::New);
    assert_eq!(*facts.calls.lock().unwrap(), ["APIKEYRING"]);
    assert!(!format!("{out:?}").contains(secret));
}

#[test]
fn api_key_uri_fields_redact_whole_rows_and_neutral_environment_facts() {
    let secret = "sk-query-fixture";
    for field in ["api_key", "apikey", "%61pi%5Fkey"] {
        let uri = format!("sftp://irena@dev.example/var/log?{field}={secret}");
        let out = basic(parse_gtk_bookmarks(format!("{uri} {secret}\n").as_bytes()).unwrap());
        assert_eq!(out.candidates[0].reason, Some(R::Credentials));
        assert!(!format!("{out:?}").contains(secret));
        let facts = Arc::new(Facts {
            environment: vec![("ROOT".into(), uri.into())],
            ..Default::default()
        });
        let out = classify(
            source(S::TotalCommander, vec![text("neutral", "%ROOT%/folder")]),
            &FavoriteSnapshot::default(),
            &[],
            BTreeMap::new(),
            facts,
            ImportPlatform::current(),
        )
        .unwrap();
        assert_eq!(out.candidates[0].reason, Some(R::Credentials));
        assert!(!format!("{out:?}").contains(secret));
    }
    assert!(!SafeImportText::new("file:///C:/name%3Fapi_key%3Dliteral").had_credentials());
    assert!(!SafeImportText::new("sftp://host/name%23apikey%3Dliteral").had_credentials());
}

#[test]
fn override_name_byte_budget_accepts_source_text_bound_and_refuses_one_more() {
    let limit = quickthorn_core::favorites_interchange::MAX_SOURCE_LINE_BYTES;
    let parsed = source(S::TotalCommander, vec![text("bound", &local("bound"))]);
    let accepted = classify(
        parsed.clone(),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::from([("N".repeat(limit), "part".into())]),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    );
    assert!(accepted.is_ok());
    let error = classify(
        parsed,
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::from([("N".repeat(limit + 1), "part".into())]),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap_err();
    assert_eq!(
        error,
        FavoritesInterchangeError::LimitExceeded {
            bound: quickthorn_api::FavoritesImportBound::VariableBytes,
            limit: limit as u64
        }
    );
}

#[test]
fn override_value_byte_budget_accepts_four_kib_and_refuses_one_more() {
    let limit = 4 * 1024;
    let parsed = source(S::TotalCommander, vec![text("bound", &local("bound"))]);
    assert!(classify(
        parsed.clone(),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::from([("ROOT".into(), "v".repeat(limit))]),
        Arc::new(Facts::default()),
        ImportPlatform::current()
    )
    .is_ok());
    let error = classify(
        parsed,
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::from([("ROOT".into(), "v".repeat(limit + 1))]),
        Arc::new(Facts::default()),
        ImportPlatform::current(),
    )
    .unwrap_err();
    assert_eq!(
        error,
        FavoritesInterchangeError::LimitExceeded {
            bound: quickthorn_api::FavoritesImportBound::VariableBytes,
            limit: limit as u64
        }
    );
}

#[test]
fn remote_api_key_reference_redacts_context_even_without_a_saved_connection() {
    let secret = "sk-remote-context-fixture";
    let document = String::from_utf8(remote_document(&["{env:OPENAI_API_KEY}/logs"]))
        .unwrap()
        .replace("remote-0", secret);
    let facts = Arc::new(Facts {
        environment: vec![("OPENAI_API_KEY".into(), secret.into())],
        ..Default::default()
    });
    let out = classify(
        parse_quickthorn_favorites(document.as_bytes()).unwrap(),
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::new(),
        facts.clone(),
        ImportPlatform::current(),
    )
    .unwrap();
    assert_eq!(out.candidates[0].reason, Some(R::Credentials));
    assert!(!format!("{out:?}").contains(secret));
    assert!(facts.calls.lock().unwrap().is_empty());
}

#[cfg(windows)]
#[test]
fn verbatim_disk_paths_keep_existing_local_routing_in_native_text_and_fixed_forms() {
    let verbatim = r"\\?\C:\fixture";
    let parsed = source(
        S::TotalCommander,
        vec![
            entry("native", ImportTarget::Native(PathBuf::from(verbatim))),
            text("text", verbatim),
            text("override", r"%ROOT%\tail"),
        ],
    );
    let out = classify(
        parsed,
        &FavoriteSnapshot::default(),
        &[],
        BTreeMap::from([("ROOT".into(), verbatim.into())]),
        Arc::new(Facts::default()),
        ImportPlatform::Windows,
    )
    .unwrap();
    let mut seen = std::collections::HashSet::new();
    for (row, path) in out
        .candidates
        .iter()
        .zip(["C:/fixture", "C:/fixture", "C:/fixture/tail"])
    {
        let expected = exact_local(path);
        let status = if seen.insert(expected.clone()) {
            Status::New
        } else {
            Status::DuplicateInSource
        };
        assert_eq!(row.status, status);
        assert_eq!(target(row), &expected);
    }
}
