//! Integration tests for this crate, compiled as ONE test binary.
//!
//! Each `tests/<name>.rs` file is a module here. Cargo's test auto-discovery is off
//! (`autotests = false`), so a new test file must be added as `mod <name>;` below.
//! Run one file's tests: `cargo test -p <crate> --test integration <name>::`.

mod archive_fuzz_corpus;
mod archive_hostile_fixtures;
mod archive_pack;
mod archive_password;
mod archive_verify;
mod conformance_archive;
mod conformance_local;
mod conformance_remote;
mod conformance_sftp;
mod guarded_relocation;
mod hostile_local;
mod hostile_write_local;
mod iso_archive_provider;
mod local_bounded_read;
mod local_fast_copy_errors;
mod local_fast_copy_windows;
mod local_no_replace;
mod local_no_replace_refusals;
mod local_strict_metadata;
mod local_undo;
mod local_write_atomicity;
mod native_projection;
mod object_identity;
mod parallel_items;
mod platform_local_mount;
mod project_places_initial_read;
mod provider_kind;
mod provider_undo_capabilities;
mod rar_archive_provider;
mod rar_feature_gate;
mod set_attributes;
mod sevenz_archive_provider;
mod sftp_auth;
mod sftp_no_replace;
mod sftp_provider;
mod tar_archive_provider;
mod watch_delete_probe;
mod watch_stream_contracts;
mod write_publication_proof;
mod zip_archive_provider;

/// With `autotests = false`, Cargo ignores new `tests/*.rs` files unless a test-crate root
/// declares them. This fails if a file was added without a `mod` line, so no test is
/// silently skipped.
#[test]
fn every_test_file_is_registered() {
    let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let tests_dir = crate_dir.join("tests");
    let manifest = std::fs::read_to_string(crate_dir.join("Cargo.toml")).expect("read Cargo.toml");
    let roots: Vec<String> = manifest
        .lines()
        .filter_map(|l| l.trim().strip_prefix("path = \"tests/"))
        .filter_map(|l| l.strip_suffix('"'))
        .map(str::to_owned)
        .collect();
    let mut declared = String::new();
    for root in &roots {
        declared.push_str(&std::fs::read_to_string(tests_dir.join(root)).expect("read test root"));
    }
    let mut missing = Vec::new();
    for entry in std::fs::read_dir(&tests_dir).expect("read tests dir") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let file = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        let stem = file.trim_end_matches(".rs");
        if !roots.contains(&file) && !declared.contains(&format!("mod {stem};")) {
            missing.push(file);
        }
    }
    assert!(
        missing.is_empty(),
        "tests/ files not registered in a test root (add `mod <name>;` to tests/integration.rs): {missing:?}"
    );
}
