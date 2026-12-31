use super::find_index_tests::{fixture, indexed_workspace, native_root, wait_for_find};
use crate::{build_registry, name_filter::FindNameMatcher};
use proptest::prelude::*;
use quickthorn_api::{
    FindIndexFallbackReason as Reason, FindNameMode, FindOutcome, FindRootState, FindSource,
};
use quickthorn_platform::name_index::{
    find_name_matches, translate, BackendId, IndexError, IndexProbe, NameIndex, NameMode, QueryEnd,
    QueryRequest, RootCoverage, BATCH_SIZE, CANDIDATE_LIMIT,
};
use quickthorn_testkit::{FakeNameIndex, FakeVfs, QueryFault};
use quickthorn_vfs::{DeleteMode, TargetKind, VPath, VfsProvider};
use serde_json::json;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

fn hits(ws: &super::Workspace) -> BTreeSet<String> {
    let session = ws.find_session().unwrap();
    (0..session.hit_count())
        .map(|i| session.hit_at(i as usize).unwrap().path.display())
        .collect()
}

fn scripted(paths: Vec<std::path::PathBuf>) -> FakeNameIndex {
    let query = translate(BackendId::Plocate, "*.txt", NameMode::Text)
        .unwrap()
        .remove(0);
    super::find_index_tests::covered().with_candidates(native_root(), query, paths)
}

#[cfg(windows)]
#[test]
fn find_index_worker_windows_spellings() {
    let plain = Path::new(r"c:\work");
    let verbatim = Path::new(r"\\?\C:\work");
    let live = "report.txt";
    let stale = "deleted.txt";
    let expected = VPath::parse(&format!("/{live}")).unwrap();
    let query = translate(BackendId::Everything, "*.txt", NameMode::Text)
        .unwrap()
        .remove(0);
    for (provider_root, script_root, mut candidates) in [
        (verbatim, verbatim, vec![plain.join(live)]),
        (verbatim, plain, vec![plain.join(live), verbatim.join(live)]),
        (plain, verbatim, vec![verbatim.join(live)]),
    ] {
        candidates.push(plain.join(stale));
        let vfs = FakeVfs::builder()
            .dir("/")
            .file(&expected.display(), 5)
            .build()
            .with_native_root(provider_root.to_path_buf());
        let mut mounts = quickthorn_vfs::MountTable::new();
        mounts.mount(VPath::root(), Arc::new(vfs));
        let mut ws = super::Workspace::new(mounts, VPath::root(), VPath::root()).unwrap();
        ws.set_name_index(Arc::new(
            FakeNameIndex::available(BackendId::Everything)
                .with_coverage(provider_root, RootCoverage::Covered)
                .with_candidates(script_root, query.clone(), candidates),
        ));
        build_registry()
            .unwrap()
            .dispatch(
                &mut ws,
                "find.start",
                json!({"name":"*.txt", "index":"require"}),
            )
            .unwrap();
        wait_for_find(&ws);

        let session = ws.find_session().unwrap();
        assert_eq!(
            hits(&ws),
            BTreeSet::from([expected.display()]),
            "provider root {provider_root:?}, script root {script_root:?}"
        );
        assert_eq!(session.hit_count(), 1);
        assert!(matches!(
            session.status().coverage.roots[0].source,
            FindSource::Index {
                stale_entries: 1,
                ..
            }
        ));
    }
}

#[test]
fn find_index_worker_searches_mixed_roots_and_deduplicates_alternatives() {
    let vfs = fixture();
    let backend =
        Arc::new(FakeNameIndex::from_fake_vfs(&vfs, &native_root(), BackendId::Plocate).unwrap());
    let (mut ws, _) = indexed_workspace(vfs);
    ws.set_name_index(backend.clone());
    let registry = build_registry().unwrap();
    registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({
                "name":"*.txt; report*", "roots":[{"path":"/"},{"path":"/remote"}], "index":"auto"
            }),
        )
        .unwrap();
    wait_for_find(&ws);
    let status = ws.find_session().unwrap().status();
    assert_eq!(
        hits(&ws),
        BTreeSet::from(["/report.txt".into(), "/remote/report.txt".into()])
    );
    assert_eq!(status.total, 2);
    assert_eq!(status.scanned, 2);
    assert_eq!(status.current_dir, None);
    assert_eq!(backend.calls().query, 2);
    assert_eq!(status.outcome, FindOutcome::CompleteFromIndex);
    assert!(!status.coverage.complete);
    assert_eq!(
        status.coverage.roots[1].fallback_reason,
        Some(Reason::RootNotLocal)
    );
    assert_eq!(
        status.query.unwrap().roots[0].source,
        status.coverage.roots[0].source
    );
}

#[test]
fn find_index_worker_drops_deleted_files_and_link_ancestors() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .file("/gone.txt", 1)
        .file("/live.txt", 1)
        .file("/link/ignored.txt", 1)
        .symlink("/link", Some(TargetKind::Dir))
        .build();
    let root = native_root();
    let backend = scripted(vec![
        root.join("gone.txt"),
        root.join("live.txt"),
        root.join("link").join("ignored.txt"),
        root.join("..").join("outside.txt"),
    ]);
    vfs.delete(&VPath::parse("/gone.txt").unwrap(), DeleteMode::Single)
        .unwrap();
    let (mut ws, _) = indexed_workspace(vfs);
    ws.set_name_index(Arc::new(backend));
    let registry = build_registry().unwrap();
    registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({"name":"*.txt", "index":"require"}),
        )
        .unwrap();
    wait_for_find(&ws);
    assert_eq!(hits(&ws), BTreeSet::from(["/live.txt".into()]));
    let status = ws.find_session().unwrap().status();
    assert!(matches!(
        status.coverage.roots[0].source,
        FindSource::Index {
            stale_entries: 1,
            ..
        }
    ));
    assert_eq!(status.scanned, 4);
}

#[test]
fn find_index_worker_limits_across_alternatives() {
    let root = native_root();
    let candidates = vec![root.join("report.txt"); CANDIDATE_LIMIT];
    let second = translate(BackendId::Plocate, "report*", NameMode::Text)
        .unwrap()
        .remove(0);
    let backend = Arc::new(scripted(candidates).with_candidates(
        root.clone(),
        second,
        vec![root.join("later.txt")],
    ));
    let (mut ws, _) = indexed_workspace(fixture());
    ws.set_name_index(backend.clone());
    build_registry()
        .unwrap()
        .dispatch(
            &mut ws,
            "find.start",
            json!({"name":"*.txt; report*", "index":"require"}),
        )
        .unwrap();
    wait_for_find(&ws);
    // Final review finding 1: a full cap stops before the next alternative.
    assert_eq!(backend.calls().query, 1);
    let status = ws.find_session().unwrap().status();
    assert_eq!(status.total, 1);
    assert_eq!(status.scanned, 1);
    assert_eq!(status.coverage.roots[0].state, FindRootState::Partial);
    assert_eq!(
        status.coverage.roots[0].fallback_reason,
        Some(Reason::IndexLimitReached)
    );
    assert!(matches!(
        status.coverage.roots[0].source,
        FindSource::Index { limited: true, .. }
    ));
}

#[test]
fn find_index_worker_auto_depth_zero_never_queries_the_index() {
    let (mut ws, _) = indexed_workspace(fixture());
    let backend = Arc::new(scripted(vec![]));
    ws.set_name_index(backend.clone());
    let registry = build_registry().unwrap();
    registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({"name":"*.txt","index":"auto","max_depth":0}),
        )
        .unwrap();
    wait_for_find(&ws);
    assert_eq!(hits(&ws), BTreeSet::from(["/report.txt".into()]));
    assert_eq!(backend.calls().probe, 0);
    assert_eq!(backend.calls().query, 0);
    registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({"name":"*.txt","index":"require","max_depth":0}),
        )
        .unwrap();
    wait_for_find(&ws);
    assert_eq!(backend.calls().query, 1);
    assert!(hits(&ws).is_empty());
}

#[test]
fn find_index_worker_auto_recovers_truncated_root_once() {
    let root = native_root();
    let vfs = FakeVfs::builder()
        .dir("/")
        .file("/first.txt", 1)
        .file("/second.txt", 2)
        .build();
    let (mut ws, _) = indexed_workspace(vfs);
    let backend = scripted(vec![root.join("first.txt"); CANDIDATE_LIMIT + 1]);
    ws.set_name_index(Arc::new(backend));
    build_registry()
        .unwrap()
        .dispatch(
            &mut ws,
            "find.start",
            json!({"name":"*.txt","index":"auto"}),
        )
        .unwrap();
    wait_for_find(&ws);
    let status = ws.find_session().unwrap().status();
    assert_eq!(status.total, 2);
    assert_eq!(
        hits(&ws),
        BTreeSet::from(["/first.txt".into(), "/second.txt".into()])
    );
    assert_eq!(status.outcome, FindOutcome::Exhausted);
    assert_eq!(
        status.coverage.roots[0].fallback_reason,
        Some(Reason::IndexLimitReached)
    );
}

#[test]
fn find_index_worker_auto_recovers_after_provider_errors() {
    for (mode, fault, hits_expected, outcome, reason) in [
        (
            "auto",
            QueryFault::Timeout,
            1,
            FindOutcome::Exhausted,
            Reason::ProbeTimeout,
        ),
        (
            "auto",
            QueryFault::FailAfter(0),
            1,
            FindOutcome::Exhausted,
            Reason::IndexQueryFailed,
        ),
        (
            "auto",
            QueryFault::FailAfter(1),
            1,
            FindOutcome::Exhausted,
            Reason::IndexQueryFailed,
        ),
        (
            "require",
            QueryFault::FailAfter(0),
            0,
            FindOutcome::CompleteFromIndex,
            Reason::IndexQueryFailed,
        ),
    ] {
        let (mut ws, _) = indexed_workspace(fixture());
        let backend = scripted(vec![native_root().join("gone.txt")]).with_query_fault(fault);
        ws.set_name_index(Arc::new(backend));
        build_registry()
            .unwrap()
            .dispatch(&mut ws, "find.start", json!({"name":"*.txt", "index":mode}))
            .unwrap();
        wait_for_find(&ws);
        let status = ws.find_session().unwrap().status();
        assert_eq!(status.total, hits_expected, "{fault:?}");
        assert_eq!(status.outcome, outcome);
        assert_eq!(status.coverage.roots[0].fallback_reason, Some(reason));
        if outcome == FindOutcome::CompleteFromIndex {
            assert_eq!(status.coverage.roots[0].state, FindRootState::Partial);
        }
    }
}

// Hold the worker at a known batch boundary so Stop and Cancel do not depend
// on how quickly the test thread is scheduled.
struct PausedIndex {
    fake: FakeNameIndex,
    arrived: mpsc::Sender<()>,
    exited: mpsc::Sender<QueryEnd>,
}

impl NameIndex for PausedIndex {
    fn probe(&self, deadline: Instant) -> IndexProbe {
        self.fake.probe(deadline)
    }

    fn coverage(&self, root: &Path, deadline: Instant) -> RootCoverage {
        self.fake.coverage(root, deadline)
    }

    fn query(
        &self,
        request: &QueryRequest<'_>,
        sink: &mut dyn FnMut(Vec<PathBuf>),
        cancel: &AtomicBool,
    ) -> Result<QueryEnd, IndexError> {
        let end = self.fake.query(
            request,
            &mut |batch| {
                sink(batch);
                self.arrived.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(30);
                while !cancel.load(Ordering::Acquire) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(1));
                }
            },
            cancel,
        )?;
        self.exited.send(end).unwrap();
        Ok(end)
    }
}

#[test]
fn find_index_worker_stop_and_cancel_signal_the_backend() {
    for command in ["find.stop", "find.cancel"] {
        let root = native_root();
        let mut candidates = vec![root.join("report.txt"); BATCH_SIZE];
        candidates.push(root.join("gone.txt"));
        let (arrived, at_boundary) = mpsc::channel();
        let (exited, backend_result) = mpsc::channel();
        let backend = PausedIndex {
            fake: scripted(candidates),
            arrived,
            exited,
        };
        let (mut ws, _) = indexed_workspace(fixture());
        ws.set_name_index(Arc::new(backend));
        let registry = build_registry().unwrap();
        registry
            .dispatch(
                &mut ws,
                "find.start",
                json!({"name":"*.txt", "index":"require"}),
            )
            .unwrap();
        at_boundary.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(
            ws.find_session().unwrap().current_dir().as_deref(),
            Some("/")
        );
        registry.dispatch(&mut ws, command, json!(null)).unwrap();
        assert_eq!(
            backend_result
                .recv_timeout(Duration::from_secs(30))
                .unwrap(),
            QueryEnd::Cancelled
        );
        if command == "find.stop" {
            wait_for_find(&ws);
            let status = ws.find_session().unwrap().status();
            assert_eq!(status.outcome, FindOutcome::Stopped);
            assert_eq!(status.scanned, 1);
            assert_eq!(status.total, 1);
        } else {
            assert!(ws.find_session().is_none());
        }
    }
}

#[test]
fn find_index_worker_defers_nested_walk_hits_to_the_inner_root() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/docs")
        .file("/docs/report.txt", 1)
        .file("/top.txt", 2)
        .build();
    let root = native_root();
    let backend = FakeNameIndex::from_fake_vfs(&vfs, &root, BackendId::Plocate)
        .unwrap()
        .with_coverage(root.join("docs"), RootCoverage::Unknown);
    let (mut ws, _) = indexed_workspace(vfs);
    ws.set_name_index(Arc::new(backend));
    let registry = build_registry().unwrap();
    registry
        .dispatch(
            &mut ws,
            "find.start",
            json!({
                "name":"*.txt", "roots":[{"path":"/"},{"path":"/docs"}], "index":"auto"
            }),
        )
        .unwrap();
    wait_for_find(&ws);
    let status = ws.find_session().unwrap().status();
    assert_eq!(status.total, 2);
    assert_eq!(
        hits(&ws),
        BTreeSet::from(["/docs/report.txt".into(), "/top.txt".into()])
    );
    assert_eq!(
        status.coverage.roots[1].fallback_reason,
        Some(Reason::CoverageUnknown)
    );
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, failure_persistence: None, ..ProptestConfig::default() })]
    #[test]
    fn find_index_worker_matches_walk(
        files in prop::collection::vec(("[a-cA-C*?]{1,5}", 0usize..4, 1u64..100), 0..18),
        pattern in prop_oneof![
            prop::sample::select(vec!["*.txt", "a?*", "b;*.rs", "b.txt", "?; a*.txt", "Ba?.txt; a*B.txt"])
                .prop_map(str::to_owned),
            "[a-cA-C][*?]\\.txt; [a-cA-C][*?]\\.txt",
        ],
        mode in prop::sample::select(vec!["text", "wildcard", "exact"]),
        match_case in any::<bool>(),
        hidden in any::<bool>(),
        depth in 0u32..4,
        min_size in 1u64..45,
    ) {
        let vfs = files.into_iter().fold(
            FakeVfs::builder().dir("/").dir("/keep/nested").dir("/skip").hidden_dir("/hidden")
                .file("/A.txt", min_size).file("/Ba?.txt", min_size).file("/a*B.txt", min_size),
            |builder, (name, folder, size)| {
                let folder = ["", "/keep/nested", "/skip", "/hidden"][folder];
                builder.file(&format!("{folder}/{name}.txt"), size)
            }).build();
        let backend = FakeNameIndex::from_fake_vfs(&vfs, &native_root(), BackendId::Plocate).unwrap();
        let (mut ws, _) = indexed_workspace(vfs);
        ws.set_name_index(Arc::new(backend));
        let registry = build_registry().unwrap();
        let mut args = json!({
            "name":pattern, "name_mode":mode, "name_match_case":match_case, "max_depth":depth, "size_min":min_size,
            "exclude_folders":["skip"], "hidden":if hidden { "exclude" } else { "include" },
            "index":"off"
        });
        registry.dispatch(&mut ws, "find.start", args.clone()).unwrap();
        wait_for_find(&ws);
        let walk = hits(&ws);
        args["index"] = json!("require");
        registry.dispatch(&mut ws, "find.start", args).unwrap();
        wait_for_find(&ws);
        prop_assert_eq!(hits(&ws), walk);
    }

    #[test]
    fn find_index_worker_translation_agrees_with_find_matcher(
        pattern in prop_oneof!["[a-ciIkK*?\\[\\] .]{1,8}", "[a-c]{1,4}; [iIkK*?]{1,4}", Just("k?; \u{130}*".to_string())],
        basename in prop_oneof!["[a-ciIkK\u{212a}\u{131}\u{130}*?\\[\\] .]{1,8}", Just("\u{212a}\u{131}".to_string()), Just("a.txt".to_string())],
        case_sensitive in any::<bool>(),
        mode in prop::sample::select(vec![(NameMode::Text, FindNameMode::Text), (NameMode::Wildcard, FindNameMode::Wildcard), (NameMode::Exact, FindNameMode::Exact)]),
    ) {
        let core = FindNameMatcher::with_mode(&pattern, case_sensitive, mode.1).unwrap().matches(&basename);
        prop_assert_eq!(find_name_matches(&pattern, mode.0, case_sensitive, &basename), core);
        for backend in [BackendId::Everything, BackendId::Spotlight, BackendId::Plocate, BackendId::Mlocate] {
            if let Ok(queries) = translate(backend, &pattern, mode.0) {
                prop_assert!(!core || queries.iter().any(|query| query.matches(&basename)),
                    "{:?} narrowed {:?} for {:?}", backend, pattern, basename);
            }
        }
    }
}
