//! Integration tests for this crate, compiled as ONE test binary.
//!
//! Each `tests/<name>.rs` file is a module here. Cargo's test auto-discovery is off
//! (`autotests = false`), so a new test file must be added as `mod <name>;` below.
//! Run one file's tests: `cargo test -p <crate> --test integration <name>::`.

mod accent_colors;
mod alias_args_contract;
mod appearance_settings;
mod binding_metadata;
mod binding_preview;
mod change_attributes_and_split_files;
mod command_binding_details;
mod command_dock;
mod compare_dirs;
mod connection_attempt_wire;
mod cursor_generation;
mod diag_watch_retention;
mod directory_sync;
mod directory_sync_network;
mod directory_sync_plan;
mod discovered_locations_contract;
mod discovery_observations;
mod drop_destination;
mod dropped_favorite_folder;
mod dynamic_activation;
mod dynamic_async_resolution;
mod dynamic_catalog_availability;
mod dynamic_command_registry;
mod dynamic_draft_offsets;
mod dynamic_input_commands;
mod dynamic_missing_creation;
mod dynamic_newest_resolution;
mod dynamic_no_io_resolution;
mod dynamic_pick_control;
mod dynamic_pick_only;
mod dynamic_repo_resolution;
mod dynamic_target_observations;
mod dynamic_template_example;
mod dynamic_template_input;
mod dynamic_template_parser;
mod dynamic_template_store;
mod dynamic_template_versions;
mod enumeration_probe;
mod favorite_alias_commit;
mod favorite_alias_measurements;
mod favorite_alias_paths;
mod favorite_alias_store;
mod favorite_alias_transfer;
mod favorite_binding_dispatch;
mod favorite_binding_writes;
mod favorite_durable_identity;
mod favorite_dynamic_inputs;
mod favorite_dynamic_targets;
mod favorite_folds;
mod favorite_health_runtime;
mod favorite_health_settings;
mod favorite_places_baseline;
mod favorite_places_contract;
mod favorite_places_example;
mod favorite_places_groups;
mod favorite_places_landing;
mod favorite_places_pairs;
mod favorite_places_presets;
mod favorite_places_registry;
mod favorite_places_remote;
mod favorite_places_search;
mod favorite_places_store;
mod favorite_places_undo;
mod favorite_relocation_lookup;
mod favorite_state_store;
mod favorites_binding_meta;
mod favorites_interchange_apply;
mod favorites_interchange_bounds;
mod favorites_interchange_catalog;
mod favorites_interchange_classification;
mod favorites_interchange_dc;
mod favorites_interchange_dispatch;
mod favorites_interchange_export;
mod favorites_interchange_gtk;
mod favorites_interchange_preview;
mod favorites_interchange_properties;
mod favorites_interchange_quick_access;
mod favorites_interchange_quickthorn;
mod favorites_interchange_regressions;
mod favorites_interchange_tc;
mod favorites_interchange_tc_encoding;
mod favorites_outline;
mod favorites_quick_access_binding;
mod favorites_regressions;
mod favorites_remote;
mod favorites_store;
mod file_activate;
mod file_activate_errors;
mod file_activate_source;
mod file_commands;
mod file_interchange;
mod file_tools;
mod find_archive_jump_and_feed;
mod find_archive_search;
mod find_close_results;
mod find_preview;
mod find_results_view;
mod folder_activation;
mod folder_connection_source;
mod folder_destination_resolution;
mod folder_destination_search;
mod folder_loose_match;
mod folder_search;
mod folder_suggestions_api;
mod folder_suggestions_contract;
mod folder_suggestions_evaluate;
mod folder_suggestions_gate;
mod folder_suggestions_query;
mod folder_suggestions_regressions;
mod folder_suggestions_scale;
mod folder_suggestions_settings;
mod folder_suggestions_store;
mod folder_suggestions_visits;
mod folder_suggestions_writes;
mod folder_tree_api;
mod folder_tree_commands;
mod folder_tree_follow;
mod folder_tree_keys;
mod folder_tree_reconcile;
mod folder_tree_settings;
mod git_file_diff;
mod git_file_history;
mod git_rescan_triggers;
mod git_window_markers;
mod help_command;
mod history_settings;
mod history_window;
mod hotlist_destination_window;
mod hotlist_store;
mod hotlist_workspace;
mod job_surface;
mod legacy_connection_routing;
mod local_calendar;
mod location_availability;
mod managed_agent_wiring;
mod managed_unified_root;
mod multi_rename_commands;
mod network_api_surface;
mod network_browser_regressions;
mod network_catalogue;
mod network_connections_regressions;
mod network_navigation_preflight;
mod observation_contracts;
mod one_event_stream;
mod open_intent_guards;
mod operation_reconciliation;
mod pane_background_scope;
mod pane_chrome;
mod pane_chrome_dispatch;
mod pane_item_activation_catalog;
mod pane_item_activation_docs;
mod pane_item_activation_e2e;
mod pane_item_activation_enter;
mod pane_item_activation_overrides;
mod pane_item_activation_title;
mod parallel_wiring;
mod parent_entry_exclusions;
mod parent_entry_predicate;
mod parent_entry_review_fixes;
mod parent_entry_view;
mod parent_entry_view_shape;
mod pending_cut;
mod picker_scoped_bindings;
mod project_places_activation;
mod project_places_cache;
mod project_places_commands;
mod project_places_contract;
mod project_places_discovery;
mod project_places_drive_metadata;
mod project_places_example;
mod project_places_folder_query;
mod project_places_folder_rank;
mod project_places_initial_regressions;
mod project_places_initial_validation;
mod project_places_linked_root;
mod project_places_native_root;
mod project_places_parser;
mod project_places_query;
mod project_places_setting;
mod project_places_show_file_receipt;
mod project_places_targets;
mod project_places_workers;
mod properties_route;
mod provider_identity;
mod provider_strict_errors;
mod queue_reveal;
mod recent_folders_store;
mod recent_search_store;
mod recent_searches;
mod recorded_drag_export;
mod recorded_transfer;
mod recorded_transfer_confirmation;
mod recovery_wire;
mod redo_command;
mod remote_pane_identity;
mod remote_recovery_held;
mod rename_captured_target;
mod rename_target_object_identity;
mod restore_previous_selection;
mod retry_command;
mod reveal_path;
mod route_history_bound;
mod saved_folder_chrome;
mod saved_search_store;
mod saved_search_workspace;
mod selection_context;
mod selection_parent_summary;
mod selection_range;
mod selection_range_bindings;
mod selection_summary;
mod session_routes_v2;
mod settings_system_index;
mod sftp_transfer_wiring;
mod share_browse_generations;
mod smb_mount_assistance;
mod smb_mount_assistance_command_contract;
mod transfer_commands;
mod transfer_filter_text;
mod transfer_settings;
mod transfer_validation;
mod trash_browser;
mod typed_network_routes;
mod unavailable_recovery;
mod unavailable_route;
mod unavailable_route_session_schema;
mod undo_command;
mod undo_query;
mod undo_settings;
mod viewer_search_contract;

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
