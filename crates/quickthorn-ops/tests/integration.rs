//! Integration tests for this crate, compiled as ONE test binary.
//!
//! Each `tests/<name>.rs` file is a module here. Cargo's test auto-discovery is off
//! (`autotests = false`), so a new test file must be added as `mod <name>;` below.
//! Run one file's tests: `cargo test -p <crate> --test integration <name>::`.

// Helpers shared by several test modules.
mod move_between_drives;
mod parallel_support;

mod acknowledgement;
mod archive_test;
mod backup_cleanup;
mod change_attributes;
mod collision_facts;
mod conflicts;
mod copy_keeps_dates_and_flags;
mod copy_path_negotiation;
mod crash;
mod crash_batch;
mod created_reversal;
mod decision_availability;
mod deferred_delete;
mod elevated_retry;
mod engine_overhead_probe;
mod event_throttle;
mod exact_transfer;
mod execute;
mod failed_items;
mod failure_decisions;
mod fault_matrix;
mod file_outcome_bytes;
mod history_lifecycle;
mod history_retention;
mod hostile_remote_names;
mod independence;
mod journal;
mod journal_batch;
mod journal_compaction;
mod large_file_probe;
mod location_without_file_ids;
mod managed_undo;
mod moved_sources;
mod multi_rename;
mod named_conflict_journal;
mod named_native_basename;
mod observation;
mod observation_fast_copy;
mod overwrite_backup;
mod overwrite_older;
mod pack;
mod parallel_batch;
mod parallel_batch_stop;
mod parallel_batch_undo;
mod performance_phase_1;
mod performance_phase_2;
mod persisted_outcomes;
mod phase3_skip;
mod phase3_workers;
mod plan;
mod plan_symlinks;
mod prepared_admission;
mod publish_time_collision;
mod queue;
mod queue_views;
mod recover_batch;
mod recovery;
mod redo_stack;
mod replacement_reversal;
mod resume_own_publish;
mod retry_failed;
mod retry_links;
mod retry_recovery;
mod runner_effects;
mod sftp_cross_mount;
mod split_combine;
mod throughput_probe;
mod torn_submission;
mod transfer_filter;
mod transfer_journal;
mod transfer_observation;
mod transfer_options;
mod transfer_pairs;
mod transfer_rate_limit;
mod transfer_verify;
mod trash_engine;
mod trash_group;
mod trash_jobs;
mod trash_reversal;
mod undo_large_copies;
mod undo_per_drive;
mod undo_queue;
mod undo_receipt;
mod undo_slot;
mod undo_stack;
mod undo_work_counts;
mod unpack;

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
