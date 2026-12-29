//! Explicit on-demand release measurements, never a wall-clock regression gate.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use quickthorn_api::{
    AliasCompletionWindow, AliasPathError, AliasPathOutcome, FavoriteRecord,
    FolderEntryObservation, FolderResolveArgs, FolderSearchArgs, ResolvedAliasPath,
};
use quickthorn_core::{
    alias_key, favorite_local_target, parse_alias_path, AliasIndex, FavoriteSnapshot,
    FavoriteStore, Workspace,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};
use std::{ffi::OsStr, hint::black_box, sync::Arc, time::Instant};

const COLD_SAMPLES: usize = 30;
const WARM_SAMPLES: usize = 500;
const REBUILD_SAMPLES: usize = 100;
const CASES: [(&str, u32); 6] = [
    ("@p", 20),
    ("@p", 50),
    ("@p09", 20),
    ("@absent", 20),
    ("@p0000", 20),
    ("@p0000/child/", 20),
];

fn fixture(count: usize, revision: u64) -> FavoriteSnapshot {
    // Reverse saved order differs from lexical order; the exact alias is last.
    let mut records: Vec<_> = (0..count - 1)
        .rev()
        .map(|n| {
            let mut record = FavoriteRecord::folder(
                format!("f{n}"),
                format!("Label {n}"),
                favorite_local_target(&VPath::parse(&format!("/base{n}")).unwrap()),
            );
            record.alias = Some(format!("p{n:04}"));
            record
        })
        .collect();
    let mut exact = FavoriteRecord::folder(
        "exact",
        "Exact last in saved order",
        favorite_local_target(&VPath::parse("/exact").unwrap()),
    );
    exact.alias = Some("P".into());
    records.push(exact);
    serde_json::from_value(json!({"version":3,"revision":revision,"favorite":records})).unwrap()
}

fn completion_errors(
    snapshot: &FavoriteSnapshot,
    text: &str,
    limit: u32,
    actual: Option<&AliasCompletionWindow>,
) -> Vec<&'static str> {
    let parsed = parse_alias_path(OsStr::new(text)).unwrap().unwrap();
    if parsed.has_separator {
        return if actual.is_none() {
            vec![]
        } else {
            vec!["subpath completion"]
        };
    }
    let key = alias_key(&parsed.alias);
    let exact = snapshot
        .entries()
        .iter()
        .find(|r| alias_key(r.alias.as_deref().unwrap()) == key);
    let expected: Vec<_> = exact
        .into_iter()
        .chain(snapshot.entries().iter().filter(|r| {
            alias_key(r.alias.as_deref().unwrap()).starts_with(&key)
                && Some(r.id.as_str()) != exact.map(|r| r.id.as_str())
        }))
        .collect();
    let Some(actual) = actual else {
        return vec!["missing completion window"];
    };
    let mut errors = Vec::new();
    if actual
        .rows
        .iter()
        .map(|r| &r.favorite_id)
        .collect::<Vec<_>>()
        != expected
            .iter()
            .take(limit as usize)
            .map(|r| &r.id)
            .collect::<Vec<_>>()
    {
        errors.push("exact-then-saved ids/count");
    }
    if actual.more != (expected.len() > limit as usize) {
        errors.push("more");
    }
    if actual.store_revision != snapshot.revision() {
        errors.push("completion revision");
    }
    if actual
        .rows
        .iter()
        .any(|r| r.insert_text != format!("@{}/", r.alias))
    {
        errors.push("insertion text");
    }
    errors
}

fn resolution_errors(
    snapshot: &FavoriteSnapshot,
    text: &str,
    actual: &Result<ResolvedAliasPath, AliasPathError>,
) -> Vec<&'static str> {
    let parsed = parse_alias_path(OsStr::new(text)).unwrap().unwrap();
    let key = alias_key(&parsed.alias);
    let record = snapshot
        .entries()
        .iter()
        .find(|r| alias_key(r.alias.as_deref().unwrap()) == key);
    match (record, actual) {
        (Some(record), Ok(actual)) => {
            let mut path =
                quickthorn_core::favorite_local_path(record.folder_target().unwrap()).unwrap();
            for segment in &parsed.segments {
                path.push(quickthorn_vfs::VfsName::from(segment.clone()));
            }
            let mut errors = Vec::new();
            if actual.favorite_id != record.id || actual.target != favorite_local_target(&path) {
                errors.push("resolved identity/target");
            }
            if actual.store_revision != snapshot.revision()
                || actual.directory_intent != parsed.directory_intent
                || actual.bare != parsed.bare
            {
                errors.push("resolution revision/intent");
            }
            errors
        }
        (None, Err(AliasPathError::UnknownAlias { suggestions, .. })) => {
            let expected: Vec<_> = snapshot
                .entries()
                .iter()
                .filter(|r| alias_key(r.alias.as_deref().unwrap()).starts_with(&key))
                .take(5)
                .map(|r| &r.id)
                .collect();
            if suggestions
                .iter()
                .map(|r| &r.favorite_id)
                .collect::<Vec<_>>()
                == expected
            {
                vec![]
            } else {
                vec!["unknown suggestions"]
            }
        }
        _ => vec!["resolved/error classification"],
    }
}

fn shared_resolve(index: &AliasIndex, text: &str) -> Result<ResolvedAliasPath, AliasPathError> {
    index.resolve(&parse_alias_path(OsStr::new(text)).unwrap()?, |_| None)
}

fn workspace_resolve(ws: &Workspace, text: &str) -> Result<ResolvedAliasPath, AliasPathError> {
    match ws.resolve_folder_destination(FolderResolveArgs {
        project: None,
        dynamic_resolution: None,
        path: Some(text.into()),
        favorite_id: None,
        target: None,
        source: Default::default(),
        context: None,
        side: None,
    }) {
        Ok(result) => Ok(result.alias.expect("alias metadata")),
        Err(quickthorn_core::CoreError::AliasPath(error)) => Err(*error),
        Err(error) => panic!("unexpected error: {error}"),
    }
}

fn workspace(
    snapshot: &FavoriteSnapshot,
) -> (Workspace, Arc<FakeVfs>, tempfile::TempDir, FavoriteStore) {
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider.clone());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).unwrap();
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
    std::fs::write(store.path(), toml::to_string(snapshot).unwrap()).unwrap();
    ws.attach_hotlist_store(store.clone()).unwrap();
    // Successful queries after this corruption discriminate a store reread.
    std::fs::write(store.path(), "broken = [").unwrap();
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        provider.schedule(FaultRule::delay(op, std::time::Duration::ZERO));
    }
    (ws, provider, temp, store)
}

fn time<T>(call: impl FnOnce() -> T) -> (u64, T) {
    let start = Instant::now();
    let result = black_box(call());
    (start.elapsed().as_nanos().try_into().unwrap(), result)
}

fn series(path: &str, phase: &str, text: &str, limit: u32, samples: Vec<u64>) -> Value {
    let mut sorted = samples.clone();
    sorted.sort_unstable();
    let percentile = |p: usize| sorted[(sorted.len() * p).div_ceil(100) - 1];
    json!({"path":path,"phase":phase,"text":text,"alias_limit":limit,
        "unit":"ns","sample_count":samples.len(),"p50_ns":percentile(50),"p95_ns":percentile(95),"raw_ns":samples})
}

fn check_query(
    snapshot: &FavoriteSnapshot,
    text: &str,
    limit: u32,
    page: quickthorn_api::FolderSearchWindow,
) {
    assert!(page.rows.is_empty() && page.pairs.is_empty());
    let Some(FolderEntryObservation::Alias {
        outcome,
        completions,
    }) = page.entry
    else {
        panic!("alias observation")
    };
    assert!(completion_errors(snapshot, text, limit, completions.as_ref()).is_empty());
    let result = match *outcome {
        AliasPathOutcome::Resolved { resolution } => Ok(resolution),
        AliasPathOutcome::Error { error } => Err(error),
    };
    assert!(resolution_errors(snapshot, text, &result).is_empty());
}

fn measured_call(
    path: &str,
    index: &AliasIndex,
    ws: &Workspace,
    snapshot: &FavoriteSnapshot,
    text: &str,
    limit: u32,
    generation: u64,
) -> u64 {
    match path {
        "shared_completion" => {
            let (ns, result) = time(|| index.completions(black_box(text), limit).unwrap());
            assert!(completion_errors(snapshot, text, limit, result.as_ref()).is_empty());
            ns
        }
        "shared_resolution" => {
            let (ns, result) = time(|| shared_resolve(index, black_box(text)));
            assert!(resolution_errors(snapshot, text, &result).is_empty());
            ns
        }
        "workspace_entry_query" => {
            let query = FolderSearchArgs {
                text: text.into(),
                alias_len: limit,
                generation,
                ..Default::default()
            };
            let (ns, page) = time(|| ws.folder_search(black_box(query)).unwrap());
            check_query(snapshot, text, limit, page);
            ns
        }
        _ => {
            let (ns, result) = time(|| workspace_resolve(ws, black_box(text)));
            assert!(resolution_errors(snapshot, text, &result).is_empty());
            ns
        }
    }
}

#[test]
fn measurement_guards_discriminate_wrong_outputs() {
    let snapshot = fixture(1000, 7);
    let index = AliasIndex::new(&snapshot);
    let correct = index.completions("@p", 20).unwrap().unwrap();
    assert!(completion_errors(&snapshot, "@p", 20, Some(&correct)).is_empty());
    for mutation in 0..6 {
        let mut wrong = correct.clone();
        match mutation {
            0 => {
                wrong.rows.swap(0, 1);
            }
            1 => {
                wrong.rows.pop();
            }
            2 => {
                wrong.rows.push(wrong.rows[0].clone());
            }
            3 => wrong.more = false,
            4 => wrong.store_revision = "wrong".into(),
            _ => wrong.rows[0].insert_text = "wrong".into(),
        }
        assert!(
            !completion_errors(&snapshot, "@p", 20, Some(&wrong)).is_empty(),
            "mutation {mutation}"
        );
    }
    assert!(!completion_errors(&snapshot, "@p", 20, None).is_empty());
    assert!(!completion_errors(&snapshot, "@p0000/child/", 20, Some(&correct)).is_empty());
    let correct = shared_resolve(&index, "@p0000/child/").unwrap();
    for mutation in 0..4 {
        let mut wrong = correct.clone();
        match mutation {
            0 => wrong.target = favorite_local_target(&VPath::root()),
            1 => wrong.store_revision = "wrong".into(),
            2 => wrong.directory_intent = false,
            _ => wrong.bare = true,
        }
        assert!(!resolution_errors(&snapshot, "@p0000/child/", &Ok(wrong)).is_empty());
    }
    assert!(!resolution_errors(&snapshot, "@absent", &Ok(correct)).is_empty());
    let mut wrong = shared_resolve(&index, "@p09").unwrap_err();
    let AliasPathError::UnknownAlias { suggestions, .. } = &mut wrong else {
        panic!("unknown")
    };
    suggestions.reverse();
    assert!(!resolution_errors(&snapshot, "@p09", &Err(wrong)).is_empty());
}

#[test]
#[ignore = "explicit on-demand release latency measurement; no CI timing gate"]
fn measure_favorite_alias_latency_release() {
    assert!(
        !black_box(cfg!(debug_assertions)),
        "run this measurement with --release"
    );
    let snapshot = fixture(1000, 7);
    let mut output = Vec::new();
    let mut observed_workspace_fixtures = 0usize;
    let mut observed_provider_calls = 0usize;
    let mut observed_pending_attempts = 0usize;
    for (text, limit) in CASES {
        for path in [
            "shared_completion",
            "shared_resolution",
            "workspace_entry_query",
            "workspace_pick_only_resolution",
        ] {
            for (phase, count) in [
                ("fresh_index_first_call", COLD_SAMPLES),
                ("warm_repeated_call", WARM_SAMPLES),
            ] {
                let index = AliasIndex::new(&snapshot);
                let (mut ws, provider, _temp, _store) = workspace(&snapshot);
                observed_workspace_fixtures += 1;
                let before = ws.session_snapshot();
                if phase == "warm_repeated_call" {
                    for _ in 0..10 {
                        measured_call(path, &index, &ws, &snapshot, text, limit, 0);
                    }
                }
                let mut samples = Vec::new();
                for n in 0..count {
                    let mut fresh = if phase == "fresh_index_first_call" {
                        observed_workspace_fixtures += 1;
                        Some((AliasIndex::new(&snapshot), workspace(&snapshot)))
                    } else {
                        None
                    };
                    if let Some((index, (ws, provider, _, _))) = &mut fresh {
                        let before = ws.session_snapshot();
                        samples.push(measured_call(
                            path, index, ws, &snapshot, text, limit, n as u64,
                        ));
                        assert_eq!(ws.session_snapshot(), before);
                        observed_provider_calls += provider
                            .fault_reports()
                            .iter()
                            .map(|r| r.calls_seen as usize)
                            .sum::<usize>();
                        observed_pending_attempts += ws.connection_attempts().pending_count();
                    } else {
                        samples.push(measured_call(
                            path, &index, &ws, &snapshot, text, limit, n as u64,
                        ));
                    }
                }
                assert_eq!(ws.session_snapshot(), before);
                observed_provider_calls += provider
                    .fault_reports()
                    .iter()
                    .map(|r| r.calls_seen as usize)
                    .sum::<usize>();
                observed_pending_attempts += ws.connection_attempts().pending_count();
                output.push(series(path, phase, text, limit, samples));
            }
        }
    }
    let large = fixture(10_000, 8);
    let mut samples = Vec::new();
    for _ in 0..REBUILD_SAMPLES {
        let (ns, index) = time(|| AliasIndex::new(black_box(&large)));
        assert_eq!(index.revision(), large.revision());
        assert!(resolution_errors(
            &large,
            "@p0000/child/",
            &shared_resolve(&index, "@p0000/child/")
        )
        .is_empty());
        samples.push(ns);
    }
    output.push(series("AliasIndex::new", "rebuild_10000", "", 0, samples));
    // Storage write and FavoriteWrite::perform stay outside publication timing.
    let (mut ws, _, _temp, store) = workspace(&large);
    let mut samples = Vec::new();
    for n in 0..COLD_SAMPLES {
        let next = fixture(10_000, 9 + n as u64);
        std::fs::write(store.path(), toml::to_string(&next).unwrap()).unwrap();
        let outcome = ws.prepare_favorites_refresh().unwrap().perform();
        let (ns, result) = time(|| ws.finish_favorite_write(outcome).unwrap());
        assert_eq!(result.revision, next.revision());
        check_query(
            &next,
            "@p",
            20,
            ws.folder_search(FolderSearchArgs {
                text: "@p".into(),
                ..Default::default()
            })
            .unwrap(),
        );
        samples.push(ns);
    }
    output.push(series(
        "Workspace::finish_favorite_write",
        "publication_rebuild_10000",
        "",
        0,
        samples,
    ));
    assert_eq!(observed_provider_calls, 0);
    assert_eq!(observed_pending_attempts, 0);
    let result = json!({"schema_version":1,"fixture_aliases":snapshot.entries().len(),
        "rebuild_fixture_aliases":large.entries().len(),"profile":"release","debug_assertions":cfg!(debug_assertions),
        "percentile_method":"nearest rank ceil(n*p/100)",
        "cold_definition":"first operation on independently rebuilt in-memory index / newly attached workspace; setup and store I/O excluded; no filesystem cold-cache claim",
        "timing_scope":"single call including result allocation and parse where used; fixture setup, assertion, output and result drop excluded",
        "proposed_warm_p95_ms":50,"timing_gate":false,
        "observed_workspace_fixtures":observed_workspace_fixtures,
        "provider_counter_ops":["List","Metadata","Read"],"observed_provider_calls":observed_provider_calls,
        "observed_pending_connection_attempts":observed_pending_attempts,
        "store_proof":"store deliberately corrupted after attachment; no store-read counter exists",
        "network_proof":"pure index has no provider/store/network dependency; workspace cached resolution has no admission path; no socket-request counter exists",
        "candidate_rebuild_counter_proof":"separately executed existing workspace::folders::alias_query_tests::alias_query_materializes_no_ordinary_candidates_or_rebuilds",
        "series":output});
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../design/workspace-refresh/evidence/favorite-alias-paths/measurements/latency-samples.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(&result).unwrap()).unwrap();
    println!("ALIAS_MEASUREMENTS {}", path.display());
}
