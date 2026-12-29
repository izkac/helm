use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use quickthorn_platform::name_index::{
    translate, Availability, BackendId, CoverageReason, Freshness, IndexError, IndexProbe,
    NameIndex, NameMode, QueryEnd, QueryRequest, RootCoverage, UnavailableReason, BATCH_SIZE,
    CANDIDATE_LIMIT, PROBE_TIMEOUT,
};
use quickthorn_testkit::{FakeNameIndex, FakeVfs, NameIndexCalls, QueryFault};
use quickthorn_vfs::{RenameOptions, VPath, VfsProvider};

fn request<'a>(
    root: &'a Path,
    query: &'a quickthorn_platform::name_index::BackendQuery,
    limit: usize,
) -> QueryRequest<'a> {
    QueryRequest { root, query, limit }
}

#[test]
fn snapshot_uses_backend_matcher_and_stays_stale_after_mutation() {
    let vfs = FakeVfs::builder()
        .dir("/docs")
        .file("/docs/Old.TXT", 0)
        .file("/docs/skip.bin", 0)
        .build();
    let root = std::env::temp_dir().join("fake-index-tree");
    let backend = BackendId::Spotlight;
    let fake = FakeNameIndex::from_fake_vfs(&vfs, &root, backend).unwrap();
    let folder = root.join("docs");
    let pattern = translate(backend, "*.txt", NameMode::Wildcard).unwrap();
    let search = |index: &FakeNameIndex| {
        let mut hits = Vec::new();
        assert_eq!(
            index
                .query(
                    &request(&folder, &pattern[0], CANDIDATE_LIMIT),
                    &mut |batch| hits.extend(batch),
                    &AtomicBool::new(false),
                )
                .unwrap(),
            QueryEnd::Exhausted
        );
        hits
    };

    let deadline = Instant::now() + PROBE_TIMEOUT;
    assert_eq!(fake.coverage(&folder, deadline), RootCoverage::Covered);
    assert_eq!(
        fake.coverage(&root.with_extension("other"), deadline),
        RootCoverage::Unknown
    );
    assert!(matches!(
        fake.probe(deadline).availability,
        Availability::Available {
            freshness: Freshness::Live,
            ..
        }
    ));
    vfs.rename(
        &VPath::parse("/docs/Old.TXT").unwrap(),
        &VPath::parse("/docs/new.txt").unwrap(),
        RenameOptions::default(),
    )
    .unwrap();

    assert_eq!(search(&fake), [folder.join("Old.TXT")]);
    let rebuilt = FakeNameIndex::from_fake_vfs(&vfs, &root, backend).unwrap();
    assert_eq!(search(&rebuilt), [folder.join("new.txt")]);
}

#[test]
fn scripted_queries_enforce_failure_cutoff_and_match_request() {
    let root = std::env::temp_dir().join("fake-index-failure");
    let backend = BackendId::Everything;
    let queries = translate(backend, "first; second", NameMode::Text).unwrap();
    let paths = (0..BATCH_SIZE + 2)
        .map(|index| root.join(format!("{index}.dat")))
        .collect::<Vec<_>>();
    let cutoff = paths.len() - 1;
    let fake = FakeNameIndex::available(backend)
        .with_candidates(root.clone(), queries[0].clone(), paths.clone())
        .with_query_fault(QueryFault::FailAfter(cutoff));
    let mut seen = Vec::new();
    let cancel = AtomicBool::new(false);
    let error = fake
        .query(
            &request(&root, &queries[0], CANDIDATE_LIMIT),
            &mut |batch| seen.extend(batch),
            &cancel,
        )
        .unwrap_err();
    assert!(matches!(error, IndexError::ProcessFailed(_)));
    assert_eq!(seen, paths[..cutoff]);
    seen.clear();
    assert_eq!(
        fake.query(
            &request(&root, &queries[1], CANDIDATE_LIMIT),
            &mut |batch| seen.extend(batch),
            &cancel,
        )
        .unwrap(),
        QueryEnd::Exhausted
    );
    assert!(seen.is_empty());
    assert_eq!(
        fake.calls(),
        NameIndexCalls {
            probe: 0,
            coverage: 0,
            query: 2
        }
    );
}

#[test]
fn cancellation_after_first_batch_and_root_limit_are_enforced() {
    let root = std::env::temp_dir().join("fake-index-stream");
    let backend = BackendId::Plocate;
    let queries = translate(backend, "name", NameMode::Text).unwrap();
    let paths = (0..CANDIDATE_LIMIT + 1)
        .map(|index| root.join(format!("{index}.txt")))
        .collect::<Vec<_>>();
    let fake = FakeNameIndex::available(backend)
        .with_candidates(root.clone(), queries[0].clone(), paths)
        .with_batch_delay(Duration::from_millis(1));
    let cancel = AtomicBool::new(false);
    let mut batches = Vec::new();
    let query_request = request(&root, &queries[0], usize::MAX);
    assert_eq!(
        fake.query(
            &query_request,
            &mut |batch| {
                batches.push(batch.len());
                cancel.store(true, Ordering::Release);
            },
            &cancel,
        )
        .unwrap(),
        QueryEnd::Cancelled
    );
    assert_eq!(batches, [BATCH_SIZE]);

    cancel.store(false, Ordering::Release);
    batches.clear();
    assert_eq!(
        fake.query(
            &query_request,
            &mut |batch| batches.push(batch.len()),
            &cancel
        )
        .unwrap(),
        QueryEnd::LimitReached
    );
    assert!(batches.iter().all(|&batch| batch <= BATCH_SIZE));
    assert_eq!(batches.iter().sum::<usize>(), CANDIDATE_LIMIT);
}

#[test]
fn timeout_scripts_return_typed_results_without_a_candidate() {
    let root = std::env::temp_dir().join("fake-index-timeout");
    let backend = BackendId::Everything;
    let queries = translate(backend, "name", NameMode::Text).unwrap();
    let fake = FakeNameIndex::available(backend)
        .with_probe_delay(PROBE_TIMEOUT * 2)
        .with_coverage_delay(PROBE_TIMEOUT * 2)
        .with_coverage(root.clone(), RootCoverage::Covered)
        .with_candidates(root.clone(), queries[0].clone(), vec![root.join("name")])
        .with_query_fault(QueryFault::Timeout);
    let deadline = Instant::now() + Duration::from_millis(1);
    assert_eq!(
        fake.probe(deadline).availability,
        Availability::Unavailable {
            reason: UnavailableReason::Timeout
        }
    );
    assert_eq!(
        fake.coverage(&root, deadline),
        RootCoverage::NotCovered {
            reason: CoverageReason::Timeout
        }
    );
    let error = fake
        .query(
            &request(&root, &queries[0], CANDIDATE_LIMIT),
            &mut |_| panic!("a timed-out query published a batch"),
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert!(matches!(error, IndexError::Timeout));
    assert_eq!(
        fake.calls(),
        NameIndexCalls {
            probe: 1,
            coverage: 1,
            query: 1
        }
    );
}

#[test]
fn fixture_loads_probe_metadata_coverage_and_paths() {
    let root = std::env::temp_dir().join("fake-index-fixture");
    let other = root.join("pruned");
    let hit = root.join("Readme.TXT");
    let skipped = root.join("skip.bin");
    let src = format!(
        r#"{{
            "backend": "mlocate",
            "version": "fixture",
            "as_of_unix_seconds": 123,
            "omissions": ["Hidden names"],
            "coverage": {{ {root:?}: "covered", {other:?}: "indexing_disabled" }},
            "candidates": [{hit:?}, {skipped:?}]
        }}"#
    );
    let fake = FakeNameIndex::from_json(&src).unwrap();
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let IndexProbe {
        backend,
        version,
        availability,
    } = fake.probe(deadline);
    assert_eq!(backend, Some(BackendId::Mlocate));
    assert_eq!(version.as_deref(), Some("fixture"));
    let Availability::Available {
        freshness,
        omissions,
    } = availability
    else {
        panic!("fixture was unavailable");
    };
    assert_eq!(
        freshness,
        Freshness::AsOf(UNIX_EPOCH + Duration::from_secs(123))
    );
    assert_eq!(omissions.as_slice(), ["Hidden names"]);
    assert_eq!(fake.coverage(&root, deadline), RootCoverage::Covered);
    assert_eq!(
        fake.coverage(&other, deadline),
        RootCoverage::NotCovered {
            reason: CoverageReason::IndexingDisabled
        }
    );
    let queries = translate(BackendId::Mlocate, "*.txt", NameMode::Wildcard).unwrap();
    let mut hits = Vec::<PathBuf>::new();
    assert_eq!(
        fake.query(
            &request(&root, &queries[0], CANDIDATE_LIMIT),
            &mut |batch| hits.extend(batch),
            &AtomicBool::new(false),
        )
        .unwrap(),
        QueryEnd::Exhausted
    );
    assert_eq!(hits, [hit]);
    let unavailable =
        FakeNameIndex::from_json(r#"{"backend":"everything","unavailable":"not_running"}"#)
            .unwrap();
    assert_eq!(
        unavailable.probe(deadline).availability,
        Availability::Unavailable {
            reason: UnavailableReason::NotRunning
        }
    );
    assert!(
        FakeNameIndex::from_json(r#"{"backend":"mlocate","candidates":["relative.txt"]}"#).is_err()
    );
}
