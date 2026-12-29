//! Hidden full-scale layer-timing diagnostic for F79.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::process::Command;

fn is_expected_headroom_skip(
    exit_code: Option<i32>,
    stdout: &[u8],
    stderr: &[u8],
    fixture_dir: &std::path::Path,
) -> bool {
    if exit_code != Some(quickthorn_cli::EXIT_SOAK_SKIPPED) || !stdout.is_empty() {
        return false;
    }
    let Ok(stderr) = std::str::from_utf8(stderr) else {
        return false;
    };
    let prefix = format!(
        "copy layer timing SKIPPED: insufficient disk headroom at {}: need ",
        fixture_dir.display()
    );
    let Some(rest) = stderr.strip_prefix(&prefix) else {
        return false;
    };
    let Some(rest) = rest.strip_suffix(" available\n") else {
        return false;
    };
    let Some((required, rest)) = rest.split_once(" bytes (2x the ") else {
        return false;
    };
    let Some((projection, available)) = rest.split_once(" byte projection), have ") else {
        return false;
    };
    let (Ok(required), Ok(projection), Ok(available)) = (
        required.parse::<u64>(),
        projection.parse::<u64>(),
        available.parse::<u64>(),
    ) else {
        return false;
    };
    projection.checked_mul(2) == Some(required) && available < required
}

#[test]
fn only_distinct_copy_layer_headroom_skip_is_accepted() {
    let fixture = std::path::Path::new("/tmp/fixture");
    let stderr = b"copy layer timing SKIPPED: insufficient disk headroom at /tmp/fixture: need 846262272 bytes (2x the 423131136 byte projection), have 387751936 available\n";

    assert!(is_expected_headroom_skip(Some(3), b"", stderr, fixture));
    assert!(!is_expected_headroom_skip(Some(1), b"", stderr, fixture));
    assert!(!is_expected_headroom_skip(Some(3), b"{}", stderr, fixture));
    assert!(!is_expected_headroom_skip(
        Some(3),
        b"",
        b"copy layer timing SKIPPED: another precondition\n",
        fixture
    ));
    assert!(!is_expected_headroom_skip(
        Some(3),
        b"",
        b"copy layer timing SKIPPED: insufficient disk headroom at /tmp/fixture: need 846262271 bytes (2x the 423131136 byte projection), have 387751936 available\n",
        fixture
    ));
    assert!(!is_expected_headroom_skip(
        Some(3),
        b"",
        b"copy layer timing SKIPPED: insufficient disk headroom at /tmp/fixture: need 846262272 bytes (2x the 423131136 byte projection), have 846262272 available\n",
        fixture
    ));
}

#[test]
fn diagnostic_copies_the_same_nonempty_large_subset_through_all_three_layers() {
    let fixture_parent = tempfile::tempdir().expect("fixture parent");
    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args([
            "soak",
            "_copy-layer-timing",
            "--profile",
            "full",
            "--fixture-dir",
            fixture_parent.path().to_str().expect("utf8 fixture path"),
        ])
        // Use the production full-profile ForestSpec/size mix, only reducing
        // its entry count to the first scale guaranteed to select a large file.
        .env("QUICKTHORN_SOAK_COPY_TREE_MICRO_ENTRIES", "10000")
        .output()
        .expect("diagnostic must spawn");

    if !output.status.success() {
        assert!(
            is_expected_headroom_skip(
                output.status.code(),
                &output.stdout,
                &output.stderr,
                fixture_parent.path(),
            ),
            "stdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let report: serde_json::Value = serde_json::from_slice(&output.stdout)
        .expect("diagnostic stdout must be exactly one JSON document");
    let file_count = report["file_count"].as_u64().expect("file_count");
    let total_bytes = report["total_bytes"].as_u64().expect("total_bytes");
    assert!(file_count > 0, "the measured subset must not be empty");
    assert!(total_bytes > 0, "the measured subset must carry real bytes");
    assert_eq!(report["profile"], "full");
    assert!(report["large_file_threshold_bytes"].as_u64().unwrap() > 0);
    assert!(report["provenance"]["hostname"].as_str().is_some());
    assert!(report["provenance"]["os"].as_str().is_some());
    assert!(report["provenance"]["rustc_version"].as_str().is_some());
    assert!(report["provenance"]["git_commit"].as_str().is_some());

    let layers = report["layers"].as_array().expect("layers array");
    let names: Vec<&str> = layers
        .iter()
        .map(|layer| layer["name"].as_str().expect("layer name"))
        .collect();
    assert_eq!(
        names,
        vec![
            "native_cp",
            "local_provider_fast_copy",
            "quickthorn_ops_queue"
        ],
        "omitting or bypassing a required layer must fail"
    );
    for layer in layers {
        assert_eq!(layer["copied_files"].as_u64(), Some(file_count));
        assert_eq!(layer["copied_bytes"].as_u64(), Some(total_bytes));
        assert!(layer["seconds"].as_f64().is_some_and(|v| v > 0.0));
        assert!(layer["bytes_per_second"].as_f64().is_some_and(|v| v > 0.0));
        assert!(
            layer["mechanisms"]
                .as_array()
                .is_some_and(|values| !values.is_empty()),
            "every layer must honestly name its mechanism"
        );
    }
    assert_eq!(
        report["ordering"],
        "native_cp,local_provider_fast_copy,quickthorn_ops_queue"
    );
    #[cfg(unix)]
    let expected_cache_treatment = "sync_before_each_layer;page_cache_not_dropped";
    #[cfg(not(unix))]
    let expected_cache_treatment = "platform_sync_unavailable;page_cache_not_dropped";
    assert_eq!(report["cache_treatment"], expected_cache_treatment);
}
