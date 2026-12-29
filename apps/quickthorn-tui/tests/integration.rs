//! Integration tests for this crate, compiled as ONE test binary.
//!
//! Each `tests/<name>.rs` file is a module here. Cargo's test auto-discovery is off
//! (`autotests = false`), so a new test file must be added as `mod <name>;` below.
//! Run one file's tests: `cargo test -p <crate> --test integration <name>::`.

// Helpers shared by several test modules.
mod support;

mod engine_attach;
mod hotlist_persistence;
mod pane_item_activation_enter;
mod settings_confirm_delete;
mod settings_keymap_reuse;
mod store_isolation;
mod suggestions_store_isolation;
mod trusted_connection_context;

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
