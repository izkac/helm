use super::*;

#[test]
fn accepts_index_search_and_status_flags() {
    for mode in ["off", "auto", "require"] {
        Cli::try_parse_from(["quickthorn-cli", "find", "--index", mode, "--json"])
            .expect("search mode and JSON flags");
    }
    Cli::try_parse_from([
        "quickthorn-cli",
        "find",
        "index-status",
        "--root",
        ".",
        "--refresh",
        "--json",
    ])
    .expect("status command");
    assert!(Cli::try_parse_from(["quickthorn-cli", "find", "--index", "never"]).is_err());
}

#[test]
fn reports_walk_source_in_human_find_output() {
    let dir = tempfile::tempdir().expect("root");
    let output = run_find(
        &[dir.path().to_owned()],
        "unmatched-needle",
        None,
        FindFilterFlags {
            index: Some(CliFindIndexMode::Off),
            ..FindFilterFlags::default()
        },
        &CliFindCriteria::default(),
        0,
        50,
    )
    .expect("search");
    let sources: Vec<_> = output
        .lines()
        .filter_map(|line| line.strip_prefix("source: "))
        .collect();
    assert_eq!(sources.len(), 1, "{output}");
    let (_, summary) = sources[0].split_once('\t').expect("source after root");
    insta::assert_snapshot!("walk_source", summary);
}

#[test]
fn reports_index_source_freshness_stale_entries_and_limit() {
    let source = quickthorn_api::FindRootStatus {
        git_ignore: None,
        state: quickthorn_api::FindRootState::Partial,
        source: quickthorn_api::FindSource::Index {
            backend: quickthorn_api::FindIndexBackend::Plocate,
            freshness: quickthorn_api::FindIndexFreshness::AsOf {
                unix_ms: 1730000000000,
            },
            omissions: vec!["Network mounts were excluded".to_owned()],
            stale_entries: 2,
            limited: true,
        },
        fallback_reason: Some(quickthorn_api::FindIndexFallbackReason::IndexLimitReached),
        failure: None,
        duplicate_of: None,
    };
    let summary = find_index_cli::describe_source(&source).expect("format index source");
    insta::assert_snapshot!("index_source", summary);
    insta::assert_snapshot!(
        "index_source_wire",
        serde_json::to_string_pretty(&source).expect("serialize root status")
    );
}
