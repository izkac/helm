use super::Workspace;
use crate::clock::test_support::LocalTestClock;
use crate::{build_registry, default_keymap, handle_query};
use quickthorn_api::{
    ApiErrorKind, FindIndexFallbackReason, FindIndexUnavailableReason, Query, QueryResult,
};
use quickthorn_platform::name_index::{
    Availability, BackendId, CoverageReason, IndexProbe, RootCoverage, UnavailableReason,
};
use quickthorn_testkit::{FakeNameIndex, FakeVfs, NameIndexCalls};
use quickthorn_vfs::ProviderKind;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn workspace() -> Workspace {
    let vfs = FakeVfs::builder().dir("/").file("/report.txt", 5).build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(vfs));
    Workspace::new(mounts, VPath::root(), VPath::root()).unwrap()
}

#[test]
fn find_index_resolution_without_backend() {
    let mut ws = workspace();
    let registry = build_registry().unwrap();
    let keymap = default_keymap().unwrap();
    let result = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::FindIndexStatus {
            roots: vec![],
            refresh: false,
        },
    )
    .unwrap();
    let QueryResult::FindIndexStatus(status) = result else {
        panic!("{result:?}")
    };
    assert!(matches!(
        status.probe.availability,
        quickthorn_api::FindIndexAvailability::Unavailable {
            reason: FindIndexUnavailableReason::NoBackend,
            ..
        }
    ));
    registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({"name":"*.txt", "index":"auto"}),
        )
        .unwrap();
    let prior = ws.find_session().unwrap().source_id();
    assert_eq!(
        ws.find_session().unwrap().status().coverage.roots[0].fallback_reason,
        Some(FindIndexFallbackReason::NoBackend)
    );
    let error = registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({"name":"*.txt", "index":"require"}),
        )
        .unwrap_err();
    assert!(matches!(
        quickthorn_api::ApiError::from(error).kind,
        ApiErrorKind::IndexUnavailable {
            reason: FindIndexFallbackReason::NoBackend,
            ..
        }
    ));
    assert_eq!(ws.find_session().unwrap().source_id(), prior);
}

pub(super) fn fixture() -> FakeVfs {
    FakeVfs::builder().dir("/").file("/report.txt", 5).build()
}

pub(super) fn native_root() -> std::path::PathBuf {
    std::env::temp_dir().join("quickthorn-index-fixture")
}

pub(super) fn indexed_workspace(vfs: FakeVfs) -> (Workspace, LocalTestClock) {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(vfs.with_native_root(native_root())));
    mounts.mount(
        VPath::parse("/remote").unwrap(),
        Arc::new(fixture().with_kind(ProviderKind::Sftp)),
    );
    let clock = LocalTestClock::new();
    let ws = Workspace::new_with_clock(
        mounts,
        VPath::root(),
        VPath::root(),
        Arc::new(clock.clone()),
    )
    .unwrap();
    (ws, clock)
}

pub(super) fn wait_for_find(ws: &Workspace) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ws.find_session().unwrap().is_complete() {
        assert!(Instant::now() < deadline, "find did not settle");
        std::thread::yield_now();
    }
}

fn unavailable(reason: UnavailableReason) -> FakeNameIndex {
    FakeNameIndex::new(IndexProbe {
        backend: Some(BackendId::Plocate),
        version: None,
        availability: Availability::Unavailable { reason },
    })
}

pub(super) fn covered() -> FakeNameIndex {
    FakeNameIndex::available(BackendId::Plocate).with_coverage(native_root(), RootCoverage::Covered)
}

#[test]
fn find_index_admission_auto_content_skips_the_index_for_every_root() {
    let (mut ws, _) = indexed_workspace(fixture());
    let backend = Arc::new(covered());
    ws.set_name_index(backend.clone());
    let registry = build_registry().unwrap();
    let roots = ["/", "/remote"].map(|path| json!({"path":path}));
    registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({
                "name":"*.txt", "content":"match", "index":"auto",
                "roots":roots
            }),
        )
        .unwrap();
    wait_for_find(&ws);
    let status = ws.find_session().unwrap().status();
    let reasons: Vec<_> = status
        .coverage
        .roots
        .iter()
        .map(|root| root.fallback_reason)
        .collect();
    assert_eq!(
        reasons,
        vec![Some(FindIndexFallbackReason::CriteriaNotSupported); roots.len()]
    );
    assert_eq!(backend.calls(), NameIndexCalls::default());
}

// Final review finding 2: an empty name must be ineligible before the probe,
// like the other unsupported criteria.
#[test]
fn find_index_admission_empty_name_skips_the_index_without_probing() {
    let (mut ws, _) = indexed_workspace(fixture());
    let registry = build_registry().unwrap();
    for name in ["", " ; "] {
        let backend = Arc::new(covered());
        ws.set_name_index(backend.clone());
        registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({"name":name, "index":"auto", "root":"/"}),
            )
            .unwrap();
        wait_for_find(&ws);
        let status = ws.find_session().unwrap().status();
        assert_eq!(
            status.coverage.roots[0].fallback_reason,
            Some(FindIndexFallbackReason::CriteriaNotSupported),
            "{name:?}"
        );
        assert_eq!(backend.calls(), NameIndexCalls::default(), "{name:?}");
    }
}

#[test]
fn find_index_admission_require_content_preserves_the_prior_results() {
    let (mut ws, _) = indexed_workspace(fixture());
    let backend = Arc::new(covered());
    ws.set_name_index(backend.clone());
    let registry = build_registry().unwrap();
    registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({"name":"*.txt", "index":"off"}),
        )
        .unwrap();
    wait_for_find(&ws);
    let status = ws.find_session().unwrap().status();
    let window = ws.query_find_window(0, 20).unwrap();
    let error = registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({
                "name":"*.txt", "content":"match", "index":"require",
                "roots":[{"path":"/"},{"path":"/remote"}]
            }),
        )
        .unwrap_err();
    let error = quickthorn_api::ApiError::from(error);
    assert!(matches!(
        error.kind,
        ApiErrorKind::IndexUnavailable { root, reason: FindIndexFallbackReason::CriteriaNotSupported }
            if root.path == "/"
    ));
    assert!(error
        .reason
        .ends_with("The system index does not support these search criteria."));
    assert_eq!(ws.find_session().unwrap().status(), status);
    assert_eq!(ws.query_find_window(0, 20).unwrap(), window);
    assert_eq!(backend.calls(), NameIndexCalls::default());
}

/// Review round 2: `require` with a non-local root refuses before any port
/// call, wherever that root sits in the list.
#[test]
fn find_index_admission_require_refuses_a_remote_root_without_probing() {
    for roots in [["/", "/remote"], ["/remote", "/"]] {
        let (mut ws, _) = indexed_workspace(fixture());
        let backend = Arc::new(covered());
        ws.set_name_index(backend.clone());
        let registry = build_registry().unwrap();
        registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({"name":"*.txt", "index":"off"}),
            )
            .unwrap();
        wait_for_find(&ws);
        let status = ws.find_session().unwrap().status();
        let window = ws.query_find_window(0, 20).unwrap();
        let error = registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({
                    "name":"*.txt", "index":"require",
                    "roots": roots.map(|path| json!({"path":path}))
                }),
            )
            .unwrap_err();
        assert!(
            matches!(
                quickthorn_api::ApiError::from(error).kind,
                ApiErrorKind::IndexUnavailable { root, reason: FindIndexFallbackReason::RootNotLocal }
                    if root.path == "/remote"
            ),
            "{roots:?}"
        );
        assert_eq!(ws.find_session().unwrap().status(), status);
        assert_eq!(ws.query_find_window(0, 20).unwrap(), window);
        assert_eq!(backend.calls(), NameIndexCalls::default(), "{roots:?}");
    }
}

#[test]
fn find_index_admission_coverage_shares_one_deadline_across_roots() {
    let paths = ["/first", "/second"];
    let vfs = paths
        .into_iter()
        .fold(FakeVfs::builder(), |vfs, path| vfs.dir(path))
        .build();
    let (mut ws, _) = indexed_workspace(vfs);
    let backend = Arc::new(covered().with_coverage_delay(
        quickthorn_platform::name_index::PROBE_TIMEOUT + Duration::from_secs(1),
    ));
    ws.set_name_index(backend.clone());
    let registry = build_registry().unwrap();
    registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({
                "name":"*.txt", "index":"auto",
                "roots":paths.map(|path| json!({"path":path}))
            }),
        )
        .unwrap();
    wait_for_find(&ws);
    let status = ws.find_session().unwrap().status();
    let reasons: Vec<_> = status
        .coverage
        .roots
        .iter()
        .map(|root| root.fallback_reason)
        .collect();
    assert_eq!(
        reasons,
        vec![Some(FindIndexFallbackReason::ProbeTimeout); paths.len()]
    );
    assert_eq!(
        backend.calls(),
        NameIndexCalls {
            probe: 1,
            coverage: 1,
            query: 0
        }
    );
}

#[test]
fn find_index_admission_remote_only_does_not_probe() {
    let (mut ws, _) = indexed_workspace(fixture());
    let backend = Arc::new(unavailable(UnavailableReason::NotRunning));
    ws.set_name_index(backend.clone());
    build_registry()
        .unwrap()
        .dispatch(
            &mut ws,
            "find.start",
            json!({"name":"*.txt", "index":"auto", "root":"/remote"}),
        )
        .unwrap();
    wait_for_find(&ws);
    assert_eq!(
        ws.find_session().unwrap().status().coverage.roots[0].fallback_reason,
        Some(FindIndexFallbackReason::RootNotLocal)
    );
    assert_eq!(backend.calls(), NameIndexCalls::default());
}

#[test]
fn find_index_admission_checks_translation_before_coverage() {
    let (mut ws, _) = indexed_workspace(fixture());
    let backend = Arc::new(covered());
    ws.set_name_index(backend.clone());
    build_registry()
        .unwrap()
        .dispatch(
            &mut ws,
            "find.start",
            json!({
                "name":"\u{e9}.txt", "index":"auto",
                "roots":[{"path":"/remote"},{"path":"/"}]
            }),
        )
        .unwrap();
    wait_for_find(&ws);
    let status = ws.find_session().unwrap().status();
    assert_eq!(status.coverage.roots.len(), 2);
    for root in status.coverage.roots {
        assert_eq!(
            root.fallback_reason,
            Some(FindIndexFallbackReason::CriteriaNotSupported)
        );
    }
    assert_eq!(
        backend.calls(),
        NameIndexCalls {
            probe: 1,
            ..Default::default()
        }
    );
}

#[test]
fn find_index_resolution_reports_typed_fallbacks() {
    use FindIndexFallbackReason as Reason;
    let (mut ws, _) = indexed_workspace(fixture());
    let registry = build_registry().unwrap();
    let cases = [
        (
            covered(),
            json!({"name":"*.txt", "index":"off"}),
            Reason::SettingOff,
        ),
        (
            unavailable(UnavailableReason::NotInstalled),
            json!({"name":"*.txt", "index":"auto"}),
            Reason::BackendUnavailable,
        ),
        (
            unavailable(UnavailableReason::Timeout),
            json!({"name":"*.txt", "index":"auto"}),
            Reason::ProbeTimeout,
        ),
        (
            covered(),
            json!({"name":"*.txt", "root":"/remote", "index":"auto"}),
            Reason::RootNotLocal,
        ),
        (
            covered().with_coverage(
                native_root(),
                RootCoverage::NotCovered {
                    reason: CoverageReason::VolumeNotIndexed,
                },
            ),
            json!({"name":"*.txt", "index":"auto"}),
            Reason::RootNotCovered,
        ),
        (
            FakeNameIndex::available(BackendId::Plocate),
            json!({"name":"*.txt", "index":"auto"}),
            Reason::CoverageUnknown,
        ),
        (
            covered(),
            json!({"name":"*.txt", "content":"match", "index":"auto"}),
            Reason::CriteriaNotSupported,
        ),
        (
            covered(),
            json!({"name":"report", "regex":true, "index":"auto"}),
            Reason::CriteriaNotSupported,
        ),
    ];
    for (backend, args, expected) in cases {
        let backend = Arc::new(backend);
        ws.set_name_index(backend.clone());
        registry.dispatch(&mut ws, "find.start", args).unwrap();
        wait_for_find(&ws);
        let status = ws.find_session().unwrap().status();
        assert_eq!(status.coverage.roots[0].fallback_reason, Some(expected));
        assert_eq!(
            status.query.unwrap().roots[0].fallback_reason,
            Some(expected)
        );
        assert_eq!(backend.calls().query, 0);
        if expected == Reason::SettingOff {
            assert_eq!(backend.calls(), Default::default());
        }
    }
}

#[test]
fn find_index_resolution_require_preserves_status_and_window() {
    let (mut ws, _) = indexed_workspace(fixture());
    let registry = build_registry().unwrap();
    registry
        .dispatch(&mut ws, "find.start", json!({"name":"*.txt"}))
        .unwrap();
    wait_for_find(&ws);
    let status = ws.find_session().unwrap().status();
    let window = ws.query_find_window(0, 20).unwrap();
    ws.set_name_index(Arc::new(covered().with_coverage(
        native_root(),
        RootCoverage::NotCovered {
            reason: CoverageReason::VolumeNotIndexed,
        },
    )));
    let error = registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({"name":"report", "index":"require"}),
        )
        .unwrap_err();
    assert!(matches!(
        quickthorn_api::ApiError::from(error).kind,
        ApiErrorKind::IndexUnavailable { root, reason: FindIndexFallbackReason::RootNotCovered } if root.path == "/"
    ));
    assert_eq!(ws.find_session().unwrap().status(), status);
    assert_eq!(ws.query_find_window(0, 20).unwrap(), window);
}

#[test]
fn find_index_resolution_status_caches_only_the_probe() {
    let (mut ws, clock) = indexed_workspace(fixture());
    let backend = Arc::new(covered());
    ws.set_name_index(backend.clone());
    let registry = build_registry().unwrap();
    let keymap = default_keymap().unwrap();
    let mut query = |refresh| {
        let roots = ["/", "/remote"]
            .map(|path| quickthorn_api::FindRoot {
                path: path.into(),
                remote: None,
            })
            .to_vec();
        let result = handle_query(
            Some(&mut ws),
            &registry,
            &keymap,
            Query::FindIndexStatus { roots, refresh },
        )
        .unwrap();
        let QueryResult::FindIndexStatus(status) = result else {
            panic!("{result:?}")
        };
        assert_eq!(
            status.roots[0].coverage,
            quickthorn_api::FindIndexCoverage::Covered
        );
        assert!(matches!(
            status.roots[1].coverage,
            quickthorn_api::FindIndexCoverage::NotCovered {
                reason: quickthorn_api::FindIndexCoverageReason::RootNotLocal,
            }
        ));
    };
    assert_eq!(backend.calls(), Default::default());
    query(false);
    clock.advance(Duration::from_secs(29));
    query(false);
    assert_eq!(backend.calls().probe, 1);
    assert_eq!(backend.calls().coverage, 2);
    clock.advance(Duration::from_secs(1));
    query(false);
    assert_eq!(backend.calls().probe, 2);
    query(true);
    assert_eq!(backend.calls().probe, 3);
}

#[test]
fn find_index_browsing_keeps_the_port_idle() {
    use quickthorn_api::{FolderSearchArgs, FolderSearchMode, PaneSide, TabId};
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/docs")
        .file("/docs/report.txt", 5)
        .build();
    let (mut ws, _) = indexed_workspace(vfs);
    let backend = Arc::new(covered());
    ws.set_name_index(backend.clone());
    let tmp = tempfile::tempdir().unwrap();
    let store = crate::SettingsStore::at(tmp.path().join("settings.toml"));
    let mut settings = crate::Settings::default();
    settings.find.use_system_index = crate::UseSystemIndex::Auto;
    store.save(&settings).unwrap();
    ws.set_settings_store(store);
    let registry = build_registry().unwrap();
    let keymap = default_keymap().unwrap();

    let list = |ws: &mut Workspace| {
        let result = handle_query(
            Some(ws),
            &registry,
            &keymap,
            Query::ListWindow {
                tab: TabId::new(0),
                offset: 0,
                len: 20,
            },
        )
        .unwrap();
        assert!(matches!(result, QueryResult::Window(_)));
    };
    list(&mut ws);
    registry
        .dispatch(&mut ws, "nav.refresh", json!(null))
        .unwrap();
    ws.navigate(PaneSide::Left, VPath::parse("/docs").unwrap())
        .unwrap();
    registry
        .dispatch(&mut ws, "nav.quick_filter", json!({"pattern":"*.txt"}))
        .unwrap();
    registry
        .dispatch(
            &mut ws,
            "cursor.quick_search",
            json!({"action":"text","text":"rep"}),
        )
        .unwrap();
    list(&mut ws);
    handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::FolderSearch {
            query: FolderSearchArgs {
                mode: FolderSearchMode::Browse,
                text: "doc".into(),
                ..Default::default()
            },
        },
    )
    .unwrap();
    handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::FolderSuggestions { offset: 0, len: 20 },
    )
    .unwrap();
    let settings = handle_query(Some(&mut ws), &registry, &keymap, Query::Settings).unwrap();
    assert!(
        matches!(settings, QueryResult::Settings(value) if value.find.use_system_index == quickthorn_api::FindIndexSetting::Auto)
    );
    assert_eq!(backend.calls(), Default::default());

    // A real index-status query reaches the injected port.
    handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::FindIndexStatus {
            roots: vec![],
            refresh: true,
        },
    )
    .unwrap();
    assert_eq!(backend.calls().probe, 1);
}

#[test]
fn find_index_resolution_uses_the_published_setting_and_explicit_override() {
    let (mut ws, _) = indexed_workspace(fixture());
    let backend = Arc::new(unavailable(UnavailableReason::NotRunning));
    ws.set_name_index(backend.clone());
    let tmp = tempfile::tempdir().unwrap();
    ws.set_settings_store(crate::SettingsStore::at(tmp.path().join("settings.toml")));
    let registry = build_registry().unwrap();
    let command =
        serde_json::from_value(json!({"UpdateSettings":{"use_system_index":"auto"}})).unwrap();
    crate::handle_command(&mut ws, &registry, command).unwrap();
    registry
        .dispatch(&mut ws, "find.start", json!({"name":"*.txt"}))
        .unwrap();
    let query = ws.find_session().unwrap().status().query.unwrap();
    assert_eq!(query.index, quickthorn_api::FindIndexMode::Auto);
    assert_eq!(
        query.roots[0].fallback_reason,
        Some(FindIndexFallbackReason::BackendUnavailable)
    );
    assert_eq!(backend.calls().probe, 1);
    registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({"name":"*.txt", "index":"off"}),
        )
        .unwrap();
    let query = ws.find_session().unwrap().status().query.unwrap();
    assert_eq!(query.index, quickthorn_api::FindIndexMode::Off);
    assert_eq!(
        query.roots[0].fallback_reason,
        Some(FindIndexFallbackReason::SettingOff)
    );
    assert_eq!(backend.calls().probe, 1);
}
