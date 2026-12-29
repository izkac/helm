//! favorite-dynamic-targets task 4.1. Exercises the prepared resolution boundary;
//! dispatch/query/activation wiring belongs to task 4.4.
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use quickthorn_api::{
    DynamicTargetError as Error, FavoriteTarget, InvalidResolvedPathCause as Cause, KnownFolder,
};
use quickthorn_core::{
    favorite_local_target, parse_dynamic_template, DynamicResolutionRequest, LocalDate,
    LocalDateError, NativeKnownFolder, TemplateScope, Workspace,
};
use quickthorn_testkit::{
    FakeEnvLookup, FakeKnownFolders, FakeLocalCalendar, FakeVfs, FaultRule, OpKind,
};
use quickthorn_vfs::{MountTable, VPath};

fn root() -> PathBuf {
    PathBuf::from(if cfg!(windows) {
        "C:/no-io-fixture"
    } else {
        "/no-io-fixture"
    })
}

#[allow(clippy::expect_used)] // Fixture assertion helper, outside a #[test] body.
fn target(path: &Path) -> FavoriteTarget {
    favorite_local_target(&VPath::from_os_path(path).expect("absolute native fixture"))
}

fn date_text(date: LocalDate) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

struct Inputs {
    env: Arc<FakeEnvLookup>,
    folders: Arc<FakeKnownFolders>,
    calendar: Arc<FakeLocalCalendar>,
}

impl Inputs {
    fn new() -> Self {
        Self {
            env: Arc::new(FakeEnvLookup::default()),
            folders: Arc::new(FakeKnownFolders::default()),
            calendar: Arc::new(FakeLocalCalendar::new(LocalDate::new(2026, 12, 31))),
        }
    }

    fn request(&self) -> DynamicResolutionRequest {
        DynamicResolutionRequest::new(
            self.env.clone(),
            self.folders.clone(),
            self.calendar.clone(),
        )
    }
}

fn local(
    request: &mut DynamicResolutionRequest,
    text: &str,
) -> Result<quickthorn_core::NoIoResolution, Error> {
    let parsed = parse_dynamic_template(text, TemplateScope::Local)?;
    request.resolve(
        &FavoriteTarget::Template {
            template: text.into(),
        },
        &parsed,
    )
}

#[test]
fn one_snapshot_survives_midnight_mutation_and_pair_sides_but_next_invocation_is_fresh() {
    let inputs = Inputs::new();
    let first = LocalDate::new(2026, 12, 31).unwrap();
    let next = LocalDate::new(2027, 1, 1).unwrap();
    inputs.calendar.set(Ok(first));
    inputs.env.set("LEAF", Some("before".into()));
    inputs.folders.set(NativeKnownFolder::Documents, Ok(root()));
    let mut request = inputs.request();
    assert!(inputs.env.calls().is_empty());
    assert!(inputs.folders.calls().is_empty());
    assert_eq!(inputs.calendar.calls(), 0);
    let text = "{documents}/{yyyy}/{mm}/{dd}/{yyyy-mm}/{yyyy-mm-dd}/{env:LEAF}/{env:LEAF}";
    let left = local(&mut request, text).unwrap();
    let suffix = format!(
        "{:04}/{:02}/{:02}/{:04}-{:02}/{}/before/before",
        first.year(),
        first.month(),
        first.day(),
        first.year(),
        first.month(),
        date_text(first)
    );
    assert_eq!(left.destination.target, target(&root().join(&suffix)));
    inputs.calendar.set(Ok(next));
    inputs.env.set("LEAF", Some("after".into()));
    inputs
        .folders
        .set(NativeKnownFolder::Documents, Ok(root().join("changed")));
    let right = local(&mut request, text).unwrap();
    assert_eq!(
        right, left,
        "both saved pair sides share one request snapshot"
    );
    let remote_text = "var/log/{yyyy-mm-dd}/{yyyy}/{mm}/{dd}";
    let remote = FavoriteTarget::RemoteTemplate {
        connection_id: "disconnected".into(),
        template: remote_text.into(),
    };
    let parsed = parse_dynamic_template(remote_text, TemplateScope::Remote).unwrap();
    let result = request.resolve(&remote, &parsed).unwrap();
    assert_eq!(
        result.destination.target,
        FavoriteTarget::SavedConnection {
            connection_id: "disconnected".into(),
            relative_path: format!(
                "var/log/{}/{:04}/{:02}/{:02}",
                date_text(first),
                first.year(),
                first.month(),
                first.day()
            ),
        }
    );
    assert_eq!(result.facts.local_date, Some(date_text(first)));
    assert!(result.facts.variables.is_empty());
    assert_eq!(inputs.calendar.calls(), 1);
    assert_eq!(inputs.env.calls(), ["LEAF"]);
    assert_eq!(inputs.folders.calls(), [NativeKnownFolder::Documents]);
    assert_eq!(left.facts.variables, ["LEAF"]);
    assert_eq!(left.facts.known_folders, [KnownFolder::Documents]);
    let fresh = local(&mut inputs.request(), text).unwrap();
    assert_ne!(fresh.destination.target, left.destination.target);
    assert_eq!(fresh.facts.local_date, Some(date_text(next)));
    assert_eq!(inputs.calendar.calls(), 2);
    assert_eq!(inputs.env.calls(), ["LEAF", "LEAF"]);
    assert_eq!(inputs.folders.calls(), [NativeKnownFolder::Documents; 2]);
}

#[test]
fn native_names_use_host_equality_including_sharp_s_without_unicode_expansion() {
    let inputs = Inputs::new();
    inputs.env.set("ROOT", Some(root().into_os_string()));
    inputs.env.set("leaf", Some("lower".into()));
    inputs.env.set("LEAF", Some("upper".into()));
    inputs.env.set("CASE_ß", Some("sharp".into()));
    inputs.env.set("CASE_SS", Some("double".into()));
    let result = local(
        &mut inputs.request(),
        "{env:ROOT}/{env:leaf}/{env:LEAF}/{env:CASE_ß}/{env:CASE_SS}",
    )
    .unwrap();
    let expected = if cfg!(windows) {
        "upper/upper/sharp/double"
    } else {
        "lower/upper/sharp/double"
    };
    assert_eq!(result.destination.target, target(&root().join(expected)));
    let expected_names = if cfg!(windows) {
        vec!["ROOT", "leaf", "CASE_ß", "CASE_SS"]
    } else {
        vec!["ROOT", "leaf", "LEAF", "CASE_ß", "CASE_SS"]
    };
    assert_eq!(inputs.env.calls(), expected_names);
    assert_eq!(result.facts.variables, expected_names);
}

#[test]
fn native_values_round_trip_without_lossy_identity_or_recursive_shell_alias_expansion() {
    let inputs = Inputs::new();
    inputs.env.set("ROOT", Some(root().into_os_string()));
    #[cfg(unix)]
    let native = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![b'x', 0xff])
    };
    #[cfg(windows)]
    let native = {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[b'x' as u16, 0xd800])
    };
    inputs.env.set("NATIVE", Some(native.clone()));
    let inert = "$(echo inert)`echo inert`%ROOT%$ROOT${ROOT}@alias~{yyyy}";
    inputs.env.set("INERT", Some(inert.into()));
    let result = local(
        &mut inputs.request(),
        "{env:ROOT}/pre{env:NATIVE}post/{env:INERT}/{{braces}}",
    )
    .unwrap();
    let mut joined = OsString::from("pre");
    joined.push(native);
    joined.push("post");
    assert_eq!(
        result.destination.target,
        target(&root().join(joined).join(inert).join("{braces}"))
    );
    let wire = serde_json::to_value(&result.destination.target).unwrap();
    assert!(wire["segments"]
        .as_array()
        .unwrap()
        .iter()
        .any(|segment| segment["kind"] == "native"));
    assert_eq!(result.facts.variables, ["ROOT", "NATIVE", "INERT"]);
    assert_eq!(inputs.env.calls(), result.facts.variables);
}

#[test]
fn typed_failures_cache_missing_inputs_and_never_echo_environment_values() {
    let inputs = Inputs::new();
    let mut request = inputs.request();
    assert_eq!(
        local(&mut request, "{env:SECRET}/x"),
        Err(Error::UndefinedVariable {
            name: "SECRET".into()
        })
    );
    inputs.env.set("SECRET", Some("newly-set".into()));
    assert_eq!(
        local(&mut request, "{env:SECRET}/x"),
        Err(Error::UndefinedVariable {
            name: "SECRET".into()
        })
    );
    assert_eq!(inputs.env.calls(), ["SECRET"]);
    inputs.env.set("EMPTY", Some(OsString::new()));
    assert_eq!(
        local(&mut inputs.request(), "{env:EMPTY}"),
        Err(Error::EmptyVariable {
            name: "EMPTY".into()
        })
    );
    for (token, folder) in [
        ("home", KnownFolder::Home),
        ("desktop", KnownFolder::Desktop),
        ("documents", KnownFolder::Documents),
        ("downloads", KnownFolder::Downloads),
    ] {
        assert_eq!(
            local(&mut inputs.request(), &format!("{{{token}}}/x")),
            Err(Error::UnavailableKnownFolder { folder })
        );
    }
    inputs.calendar.set(Err(LocalDateError::Unavailable));
    inputs.env.set("ROOT", Some(root().into_os_string()));
    assert_eq!(
        local(&mut inputs.request(), "{env:ROOT}/{yyyy}"),
        Err(Error::LocalDateUnavailable)
    );
    for (value, cause) in [
        ("private-relative-value", Cause::NotAbsolute),
        ("private/../secret", Cause::Traversal),
        ("private/./secret", Cause::Traversal),
        ("private\0secret", Cause::InvalidComponent),
        ("private\nsecret", Cause::InvalidComponent),
    ] {
        inputs.env.set("SECRET", Some(value.into()));
        let error = local(&mut inputs.request(), "{env:SECRET}/x").unwrap_err();
        assert_eq!(
            error,
            Error::InvalidResolvedPath {
                cause,
                token: Some("env:SECRET".into())
            }
        );
        assert!(!serde_json::to_string(&error).unwrap().contains("private"));
    }
}

#[test]
fn substituted_absolute_fragments_never_reset_base_and_raw_dot_components_are_rejected() {
    let inputs = Inputs::new();
    inputs.env.set("ROOT", Some(root().into_os_string()));
    for value in [".", "..", "x/./y", "x/../y"] {
        inputs.env.set("BAD", Some(value.into()));
        assert_eq!(
            local(&mut inputs.request(), "{env:ROOT}/{env:BAD}"),
            Err(Error::InvalidResolvedPath {
                cause: Cause::Traversal,
                token: Some("env:BAD".into())
            })
        );
    }
    inputs
        .env
        .set("BAD", Some(root().join("reset").into_os_string()));
    assert_eq!(
        local(&mut inputs.request(), "{env:ROOT}/{env:BAD}"),
        Err(Error::InvalidResolvedPath {
            cause: Cause::UnsupportedForm,
            token: Some("env:BAD".into())
        })
    );
    // A dot assembled across part boundaries must also be checked before Path::components.
    inputs.env.set("DOT", Some(".".into()));
    assert_eq!(
        local(&mut inputs.request(), "{env:ROOT}/.{env:DOT}"),
        Err(Error::InvalidResolvedPath {
            cause: Cause::Traversal,
            token: Some("env:DOT".into())
        })
    );
    #[cfg(windows)]
    for value in [
        r"\\server\share\folder",
        r"C:relative",
        r"\rooted",
        r"C:\bad:name",
        r"C:\bad?name",
        r"C:\NUL",
        r"C:\trailing.",
    ] {
        inputs.env.set("BAD", Some(value.into()));
        assert!(
            matches!(local(&mut inputs.request(), "{env:BAD}"), Err(Error::InvalidResolvedPath { token: Some(token), .. }) if token == "env:BAD")
        );
    }
}

fn native_bytes(value: &OsStr) -> usize {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        value.as_bytes().len()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        value.encode_wide().count() * 2
    }
}

#[test]
fn native_bounds_are_distinct_from_interactive_query_budget_and_count_storage_bytes() {
    let inputs = Inputs::new();
    inputs.env.set("ROOT", Some(root().into_os_string()));
    let unit = "é";
    let width = native_bytes(OsStr::new(unit));
    for size in [32766, 32767, 32768] {
        let value = unit.repeat(size / width);
        let len = native_bytes(OsStr::new(&value));
        inputs.env.set("LARGE", Some(value.into()));
        let result = local(&mut inputs.request(), "{env:ROOT}/{env:LARGE}");
        if len > 32767 {
            assert_eq!(
                result,
                Err(Error::EnvironmentValueTooLong {
                    name: "LARGE".into(),
                    max: 32767
                })
            );
        } else {
            assert_eq!(
                result,
                Err(Error::InvalidResolvedPath {
                    cause: Cause::TooLong,
                    token: Some("env:LARGE".into())
                })
            );
        }
    }
    // Valid long paths, immediately below/at/above the final native bound.
    let separator_width = native_bytes(OsStr::new("/"));
    let base_len = native_bytes(root().as_os_str()) + separator_width;
    let letter_width = native_bytes(OsStr::new("a"));
    for size in [32768 - letter_width, 32768, 32768 + letter_width] {
        let suffix = "a".repeat((size - base_len) / letter_width);
        inputs.env.set("SUFFIX", Some(suffix.clone().into()));
        let expected = root().join(&suffix);
        assert_eq!(native_bytes(expected.as_os_str()), size);
        let result = local(&mut inputs.request(), "{env:ROOT}/{env:SUFFIX}");
        if size <= 32768 {
            assert_eq!(result.unwrap().destination.target, target(&expected));
        } else {
            assert_eq!(
                result,
                Err(Error::InvalidResolvedPath {
                    cause: Cause::TooLong,
                    token: Some("env:SUFFIX".into())
                })
            );
        }
    }
}

#[test]
fn cached_templates_resolve_from_retained_services_with_zero_actual_provider_calls_or_workspace_changes(
) {
    let inputs = Inputs::new();
    let date = LocalDate::new(2026, 12, 31).unwrap();
    inputs.calendar.set(Ok(date));
    inputs.folders.set(NativeKnownFolder::Home, Ok(root()));
    let vfs = Arc::new(FakeVfs::builder().dir("/left").dir("/right").build());
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut workspace = Workspace::new(
        mounts,
        VPath::parse("/left").unwrap(),
        VPath::parse("/right").unwrap(),
    )
    .unwrap();
    for side in [
        quickthorn_api::PaneSide::Left,
        quickthorn_api::PaneSide::Right,
    ] {
        while !workspace
            .column(side)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
    }
    workspace.set_env_lookup(inputs.env.clone());
    workspace.set_known_folders(inputs.folders.clone());
    workspace.set_local_calendar(inputs.calendar.clone());
    let dir = tempfile::tempdir().unwrap();
    let store = quickthorn_core::FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(store.path(), "version = 4\nrevision = 1\n[[favorite]]\nid = 'cached'\nname = 'Cached'\n[favorite.target]\nkind = 'template'\ntemplate = '{home}/{yyyy}'\n").unwrap();
    let snapshot = store.load().unwrap();
    let quickthorn_api::FavoritePlace::Folder(folder) = &snapshot.entries()[0].place else {
        panic!("folder fixture")
    };
    let saved = &folder.target;
    let parsed = snapshot.parsed_template(saved).unwrap();
    let before = workspace.session_snapshot();
    let store_before = std::fs::read(store.path()).unwrap();
    for op in [
        OpKind::List,
        OpKind::Metadata,
        OpKind::Read,
        OpKind::Write,
        OpKind::Mkdir,
        OpKind::Delete,
        OpKind::Rename,
    ] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let mut request = DynamicResolutionRequest::new(
        workspace.env_lookup(),
        workspace.known_folders(),
        workspace.local_calendar(),
    );
    let resolved = request.resolve(saved, parsed).unwrap();
    assert_eq!(
        resolved.destination.target,
        target(&root().join(format!("{:04}", date.year())))
    );
    for text in ["{repo}/src", "{home}/{newest:*}"] {
        assert_eq!(
            local(&mut request, text),
            Err(Error::NeedsResolution {
                template: text.into()
            })
        );
    }
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
    assert_eq!(workspace.session_snapshot(), before);
    assert_eq!(std::fs::read(store.path()).unwrap(), store_before);
    assert_eq!(inputs.folders.calls(), [NativeKnownFolder::Home]);
}

#[test]
fn wire_failures_keep_context_free_compatibility_and_exact_core_mapping() {
    let old = serde_json::json!({"kind":"local_only_token", "token":"home", "offset":0});
    let error: Error = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(serde_json::to_value(error).unwrap(), old);
    let error = Error::InvalidResolvedPath {
        cause: Cause::Traversal,
        token: Some("env:SECRET".into()),
    };
    let core = quickthorn_core::CoreError::DynamicTarget {
        error: Box::new(error.clone()),
    };
    let wire: quickthorn_api::ApiError = core.into();
    assert_eq!(
        wire.kind,
        quickthorn_api::ApiErrorKind::DynamicTarget {
            error: Box::new(error)
        }
    );
}

#[test]
fn request_captures_calendar_before_an_environment_lookup_crosses_midnight() {
    struct MidnightEnv {
        calendar: Arc<FakeLocalCalendar>,
        next: LocalDate,
        values: FakeEnvLookup,
    }
    impl quickthorn_core::EnvLookup for MidnightEnv {
        fn var_os(&self, name: &str) -> Option<OsString> {
            self.calendar.set(Ok(self.next));
            self.values.var_os(name)
        }
    }
    let first = LocalDate::new(2026, 12, 31).unwrap();
    let next = LocalDate::new(2027, 1, 1).unwrap();
    let calendar = Arc::new(FakeLocalCalendar::new(Ok(first)));
    let values = FakeEnvLookup::default();
    values.set("ROOT", Some(root().into_os_string()));
    let env = Arc::new(MidnightEnv {
        calendar: calendar.clone(),
        next,
        values,
    });
    let mut request = DynamicResolutionRequest::new(
        env.clone(),
        Arc::new(FakeKnownFolders::default()),
        calendar.clone(),
    );
    let result = local(&mut request, "{env:ROOT}/{yyyy-mm-dd}/{yyyy}/{mm}/{dd}").unwrap();
    assert_eq!(result.facts.local_date, Some(date_text(first)));
    assert_eq!(
        result.destination.target,
        target(&root().join(format!(
            "{}/{:04}/{:02}/{:02}",
            date_text(first),
            first.year(),
            first.month(),
            first.day()
        )))
    );
    assert_eq!(calendar.calls(), 1);
    let mut fresh =
        DynamicResolutionRequest::new(env, Arc::new(FakeKnownFolders::default()), calendar);
    assert_eq!(
        local(&mut fresh, "{env:ROOT}/{yyyy-mm-dd}")
            .unwrap()
            .facts
            .local_date,
        Some(date_text(next))
    );
}

#[test]
fn known_folder_bases_must_be_absolute_even_when_empty_and_remote_names_are_provider_relative() {
    let inputs = Inputs::new();
    for value in [PathBuf::new(), PathBuf::from("relative")] {
        inputs.folders.set(NativeKnownFolder::Home, Ok(value));
        assert_eq!(
            local(&mut inputs.request(), "{home}/suffix"),
            Err(Error::InvalidResolvedPath {
                cause: Cause::NotAbsolute,
                token: Some("home".into())
            })
        );
    }
    let text = "NUL/log:archive/{yyyy-mm-dd}";
    let remote = FavoriteTarget::RemoteTemplate {
        connection_id: "server".into(),
        template: text.into(),
    };
    let parsed = parse_dynamic_template(text, TemplateScope::Remote).unwrap();
    let result = inputs.request().resolve(&remote, &parsed).unwrap();
    let date = LocalDate::new(2026, 12, 31).unwrap();
    assert_eq!(
        result.destination.target,
        FavoriteTarget::SavedConnection {
            connection_id: "server".into(),
            relative_path: format!("NUL/log:archive/{}", date_text(date))
        }
    );
}

#[test]
fn native_known_folder_identity_and_invalid_base_causes_survive_the_prepared_boundary() {
    let inputs = Inputs::new();
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![0xfe])
    };
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[0xdc01])
    };
    let base = root().join(name);
    inputs
        .folders
        .set(NativeKnownFolder::Downloads, Ok(base.clone()));
    assert_eq!(
        local(&mut inputs.request(), "{downloads}/literal")
            .unwrap()
            .destination
            .target,
        target(&base.join("literal"))
    );
    for value in [root().join("a/../b"), root().join("a/./b")] {
        inputs.folders.set(NativeKnownFolder::Downloads, Ok(value));
        assert_eq!(
            local(&mut inputs.request(), "{downloads}/literal"),
            Err(Error::InvalidResolvedPath {
                cause: Cause::Traversal,
                token: Some("downloads".into())
            })
        );
    }
}

#[test]
fn environment_base_accepts_its_largest_native_value_and_rejects_the_next_storage_unit() {
    let inputs = Inputs::new();
    let unit_width = native_bytes(OsStr::new("a"));
    let max_representable = 32767 / unit_width * unit_width;
    let prefix = root().into_os_string();
    for size in [
        max_representable - unit_width,
        max_representable,
        max_representable + unit_width,
    ] {
        let mut value = prefix.clone();
        value.push("a".repeat((size - native_bytes(&prefix)) / unit_width));
        assert_eq!(native_bytes(&value), size);
        inputs.env.set("ROOT", Some(value.clone()));
        let result = local(&mut inputs.request(), "{env:ROOT}");
        if size <= 32767 {
            assert_eq!(
                result.unwrap().destination.target,
                target(Path::new(&value))
            );
            if size + native_bytes(OsStr::new("//")) > 32768 {
                assert_eq!(
                    local(&mut inputs.request(), "{env:ROOT}//"),
                    Err(Error::InvalidResolvedPath {
                        cause: Cause::TooLong,
                        token: Some("env:ROOT".into())
                    })
                );
            }
        } else {
            assert_eq!(
                result,
                Err(Error::EnvironmentValueTooLong {
                    name: "ROOT".into(),
                    max: 32767
                })
            );
        }
    }
}

#[cfg(windows)]
#[test]
fn unsupported_unc_names_the_base_supplier_only_and_never_a_later_date_token() {
    let inputs = Inputs::new();
    inputs.env.set("UNC", Some(r"\\server\share".into()));
    assert_eq!(
        local(&mut inputs.request(), "{env:UNC}/{yyyy}"),
        Err(Error::InvalidResolvedPath {
            cause: Cause::UnsupportedForm,
            token: Some("env:UNC".into())
        })
    );
    assert_eq!(
        local(&mut inputs.request(), "//server/share/{yyyy}"),
        Err(Error::InvalidResolvedPath {
            cause: Cause::UnsupportedForm,
            token: None
        })
    );
}

#[test]
fn explicit_literal_roots_and_remote_connection_root_remain_concrete() {
    let inputs = Inputs::new();
    let native_root = if cfg!(windows) { "C:/" } else { "/" };
    assert_eq!(
        local(&mut inputs.request(), native_root)
            .unwrap()
            .destination
            .target,
        target(Path::new(native_root))
    );
    let text = root().join("literal").to_str().unwrap().replace('\\', "/");
    assert_eq!(
        local(&mut inputs.request(), &text)
            .unwrap()
            .destination
            .target,
        target(&root().join("literal"))
    );
    let parsed = parse_dynamic_template("", TemplateScope::Remote).unwrap();
    let remote = FavoriteTarget::RemoteTemplate {
        connection_id: "root-only".into(),
        template: String::new(),
    };
    assert_eq!(
        inputs
            .request()
            .resolve(&remote, &parsed)
            .unwrap()
            .destination
            .target,
        FavoriteTarget::SavedConnection {
            connection_id: "root-only".into(),
            relative_path: String::new()
        }
    );
}
