//! Task 8.3: the real CLI benchmark must do work, using only small fixtures here.
#![cfg(feature = "dev-fixtures")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use serde_json::Value;
use std::process::Command;

#[test]
fn dynamic_bench_dispatches_native_resolution_and_cached_picker_with_observable_work() {
    let entries = 9;
    let favorites = 12;
    let iterations = 2;
    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args([
            "bench",
            "--dynamic-targets",
            "--entries",
            &entries.to_string(),
            "--favorites",
            &favorites.to_string(),
            "--iterations",
            &iterations.to_string(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    let report: Value = serde_json::from_str(
        text.trim()
            .strip_prefix("dynamic-bench: ")
            .expect("actual benchmark report"),
    )
    .unwrap();
    assert_eq!(report["fixture"]["entries"], entries);
    assert_eq!(report["fixture"]["favorite_count"], favorites);
    assert_eq!(report["fixture"]["distinct_templates"], favorites);
    assert_eq!(report["samples"].as_array().unwrap().len(), iterations);
    let cleanup: Value = serde_json::from_str(
        String::from_utf8(output.stderr)
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("dynamic-bench-cleanup: "))
            .expect("actual owned fixture cleanup receipt"),
    )
    .unwrap();
    assert_eq!(cleanup["removed"], true);
    assert_eq!(cleanup["root"], report["fixture"]["root"]);
    assert!(!std::path::Path::new(report["fixture"]["root"].as_str().unwrap()).exists());
    let candidates = report["fixture"]["candidates"].as_array().unwrap();
    let winner = candidates
        .iter()
        .max_by_key(|row| {
            (
                row["mtime"].as_i64().unwrap(),
                row["name"].as_str().unwrap(),
            )
        })
        .unwrap();
    assert_eq!(report["fixture"]["expected_target"], winner["target"]);
    for sample in report["samples"].as_array().unwrap() {
        let resolution = &sample["resolution"];
        assert_eq!(
            resolution["outcome"]["destination"]["target"],
            winner["target"]
        );
        assert_eq!(resolution["facts"]["newest"]["examined"], entries);
        assert_eq!(sample["resolve_work"]["list"], 1);
        assert_eq!(sample["resolve_work"]["metadata"], 0);
        assert_eq!(sample["resolve_work"]["entries"], entries);
        assert_eq!(sample["enumerate_work"]["entries"], entries);
        for name in ["list", "metadata", "entries", "env", "known", "calendar"] {
            assert_eq!(
                sample["picker_work"][name], 0,
                "picker must not resolve: {name}"
            );
        }
    }
    let open: quickthorn_api::FolderSearchWindow =
        serde_json::from_value(report["picker_witnesses"]["open"].clone()).unwrap();
    assert!(!open.rows.is_empty());
    assert!(open.rows.len() <= quickthorn_api::FolderSearchArgs::default().len as usize);
    let search: quickthorn_api::FolderSearchWindow =
        serde_json::from_value(report["picker_witnesses"]["search"].clone()).unwrap();
    // The witness is the one direct match; loose matches of other slots follow.
    assert_eq!(
        search.rows[0].favorite_id.as_deref(),
        report["fixture"]["witness_id"].as_str()
    );
    assert_eq!(
        search.rows[0].dynamic.as_ref().unwrap().template,
        report["fixture"]["witness_template"].as_str().unwrap()
    );
    for input in ["env", "known", "calendar"] {
        assert!(
            report["input_positive_control"][input].as_u64().unwrap() > 0,
            "counter must have observed real resolver calls"
        );
    }
    assert_eq!(report["backend_only"], true);
}

#[test]
fn dynamic_bench_rejects_invalid_sizes_and_incompatible_modes_without_running_fixtures() {
    for extra in [
        vec!["--entries", "1"],
        vec!["--entries", "100001"],
        vec!["--favorites", "0"],
        vec!["--favorites", "10001"],
        vec!["--iterations", "0"],
        vec!["--check"],
        vec!["--newest-file"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .args(["bench", "--dynamic-targets"])
            .args(&extra)
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "invalid options accepted: {extra:?}"
        );
        assert!(!output.stdout.starts_with(b"dynamic-bench:"));
    }
}
