//! Wire-level round trips for the observation contracts added by task 3.1
//! (`workspace-operations-redesign`): queue window/summary, transfer detail,
//! file-outcome window and the acknowledgement command.
//!
//! These tests exercise the types in isolation (serialize/deserialize
//! through `serde_json`, no dispatch layer) — the dispatch-level behavior
//! (bound enforcement, unknown-job refusal, engine wiring) lives in
//! `quickthorn-core`'s `tests/observation_contracts.rs`.

#![allow(clippy::expect_used)]

use quickthorn_api::{
    Command, CurrentItem, ElapsedTime, FileOutcomeResult, FileOutcomeRow, FileOutcomeWindow,
    FileOutcomes, JobId, Observation, Phase, RouteSummary, SourceSummary, Timing, WorkTotal,
    WorkUnit, MAX_ROW_WINDOW_LEN,
};
use serde_json::json;

fn round_trip<T>(value: &T) -> T
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    let encoded = serde_json::to_value(value).expect("value must serialize");
    serde_json::from_value(encoded).expect("value must deserialize back")
}

#[test]
fn max_row_window_len_is_the_spec_bound() {
    // frontend-api spec: "Row windows SHALL require an explicit length
    // capped at 128". Pinned here so a change to the exported constant is a
    // deliberate, visible edit rather than a silent drift.
    assert_eq!(MAX_ROW_WINDOW_LEN, 128);
}

#[test]
fn elapsed_time_unavailable_and_known_ms_both_round_trip_and_stay_distinct() {
    let unavailable = ElapsedTime::Unavailable;
    let known = ElapsedTime::KnownMs(4_500);

    assert_eq!(round_trip(&unavailable), unavailable);
    assert_eq!(round_trip(&known), known);
    assert_ne!(
        unavailable, known,
        "Unavailable must never read back as a fabricated zero-ish Known"
    );
}

#[test]
fn work_total_known_and_unknown_both_round_trip_and_stay_distinct() {
    let known = WorkTotal::Known(0);
    let unknown = WorkTotal::Unknown;

    assert_eq!(round_trip(&known), known);
    assert_eq!(round_trip(&unknown), unknown);
    assert_ne!(
        known, unknown,
        "a zero known total must not collapse onto Unknown, or vice versa"
    );
}

#[test]
fn phase3_additive_transfer_facts_preserve_legacy_unknowns() {
    let legacy: quickthorn_api::JobProgress = serde_json::from_value(json!({
        "items_done": 10, "items_total": 10, "bytes_done": 0, "bytes_total": 5000
    }))
    .expect("legacy progress");
    assert_eq!(legacy.bytes_skipped, None);
    let timing: Timing = serde_json::from_value(json!({
        "elapsed": { "KnownMs": 1000 }, "rate_bytes_per_sec": null, "eta_ms": null
    }))
    .expect("legacy timing");
    assert_eq!(timing.rate_files_per_sec, None);
    let known = quickthorn_api::JobProgress {
        bytes_skipped: Some(5000),
        ..legacy
    };
    assert_eq!(round_trip(&known).bytes_skipped, Some(5000));
}

#[test]
fn file_outcome_row_pending_settled_and_expired_all_round_trip_in_one_window() {
    let window = FileOutcomeWindow {
        rows: vec![
            FileOutcomeRow::Settled {
                path: "/dst/a.txt".into(),
                result: FileOutcomeResult::Succeeded,
                transferred: WorkTotal::Known(512),
                total: WorkTotal::Known(512),
            },
            FileOutcomeRow::Settled {
                path: "/dst/b.txt".into(),
                result: FileOutcomeResult::Failed,
                transferred: WorkTotal::Unknown,
                total: WorkTotal::Known(1_024),
            },
            FileOutcomeRow::Expired,
            FileOutcomeRow::Pending {
                path: "/dst/c.txt".into(),
                total: WorkTotal::Known(2_048),
            },
        ],
        total: 4,
        retained_from: 1,
        generation: 7,
    };

    let round_tripped = round_trip(&window);
    assert_eq!(round_tripped, window);

    // `Expired` must be its own JSON shape, never the string "Pending" or a
    // fabricated Settled result (frontend-api spec: "Missing history
    // remains distinguishable").
    let encoded = serde_json::to_value(&window).expect("serialize");
    let rows = encoded["rows"].as_array().expect("rows array");
    assert_eq!(rows[2], json!("Expired"));
    assert_ne!(rows[2], json!("Pending"));
}

#[test]
fn file_outcomes_split_known_true_and_false_round_trip_and_stay_distinct() {
    let known_split = FileOutcomes {
        succeeded: 0,
        skipped: 0,
        failed: 0,
        pending: 0,
        split_known: true,
    };
    let unknown_split = FileOutcomes {
        succeeded: 0,
        skipped: 0,
        failed: 0,
        pending: 0,
        split_known: false,
    };

    assert_eq!(round_trip(&known_split), known_split);
    assert_eq!(round_trip(&unknown_split), unknown_split);
    assert_ne!(
        known_split, unknown_split,
        "an honest all-zero split must stay distinct from an unknown one \
         with the identical zero counters — a bare 0 must never stand in \
         for both"
    );
}

#[test]
fn observation_with_absent_current_item_round_trips_as_explicit_null() {
    let observation = Observation {
        transfer: None,
        job_speed_limit: None,
        global_speed_limit: None,
        effective_speed_limit: None,
        waiting_for_speed_limit: None,
        route: RouteSummary::Remove {
            targets: SourceSummary {
                count: 2,
                representative: "/trash/a.txt".into(),
            },
        },
        phase: Phase::Settled,
        unit: WorkUnit::Items,
        total: WorkTotal::Known(2),
        current_item: None,
        file_outcomes: FileOutcomes {
            succeeded: 2,
            skipped: 0,
            failed: 0,
            pending: 0,
            split_known: true,
        },
        timing: Timing {
            elapsed: ElapsedTime::KnownMs(120),
            rate_bytes_per_sec: None,
            rate_files_per_sec: None,
            eta_ms: None,
        },
        waiting: None,
        generation: 8,
        archive_test: None,
    };

    let encoded = serde_json::to_value(&observation).expect("serialize");
    assert_eq!(
        encoded["current_item"],
        json!(null),
        "an absent current item must be an explicit null, not a missing field"
    );
    assert_eq!(round_trip(&observation), observation);
}

/// Task 3.2 finding A1: `Observation` gained an additive `generation` field
/// so a details dialog can compare it against `JobInfo::generation` and
/// discard an out-of-order reply. Two observations differing only in
/// generation must round-trip distinctly, on the wire under its own key —
/// never silently dropped or collapsed onto each other.
#[test]
fn observation_generation_is_wire_visible_and_distinguishes_two_snapshots() {
    fn observation_with_generation(generation: u64) -> Observation {
        Observation {
            transfer: None,
            job_speed_limit: None,
            global_speed_limit: None,
            effective_speed_limit: None,
            waiting_for_speed_limit: None,
            route: RouteSummary::Remove {
                targets: SourceSummary {
                    count: 1,
                    representative: "/trash/a.txt".into(),
                },
            },
            phase: Phase::Settled,
            unit: WorkUnit::Items,
            total: WorkTotal::Known(1),
            current_item: None,
            file_outcomes: FileOutcomes {
                succeeded: 1,
                skipped: 0,
                failed: 0,
                pending: 0,
                split_known: true,
            },
            timing: Timing {
                elapsed: ElapsedTime::KnownMs(50),
                rate_bytes_per_sec: None,
                rate_files_per_sec: None,
                eta_ms: None,
            },
            waiting: None,
            generation,
            archive_test: None,
        }
    }

    let earlier = observation_with_generation(3);
    let later = observation_with_generation(4);

    assert_eq!(round_trip(&earlier), earlier);
    assert_eq!(round_trip(&later), later);
    assert_ne!(
        earlier, later,
        "two observations naming different generations must stay distinct"
    );

    let encoded = serde_json::to_value(&later).expect("serialize");
    assert_eq!(
        encoded["generation"],
        json!(4),
        "generation must be a wire-visible field a frontend can read directly"
    );
}

#[test]
fn current_item_with_unknown_transferred_round_trips() {
    // A cheap action (rename/trash/delete/mkdir/create-file) has no byte
    // stream — `transferred` is `Unknown`, never a fabricated zero.
    let item = CurrentItem {
        verification: None,
        path: "/src/big.iso".into(),
        total: WorkTotal::Known(0),
        transferred: WorkTotal::Unknown,
    };
    assert_eq!(round_trip(&item), item);
}

#[test]
fn acknowledge_issues_command_round_trips() {
    let command = Command::AcknowledgeIssues {
        job: JobId::new(42),
        version: 3,
    };
    assert_eq!(round_trip(&command), command);
}

#[test]
fn route_summary_every_variant_round_trips() {
    let variants = vec![
        RouteSummary::Transfer {
            sources: SourceSummary {
                count: 3,
                representative: "/src/a.txt".into(),
            },
            destination: "/dst".into(),
        },
        RouteSummary::Rename {
            from: "/a.txt".into(),
            to: "/b.txt".into(),
        },
        RouteSummary::MultiRename {
            pairs: SourceSummary {
                count: 2,
                representative: "/a.txt".into(),
            },
            representative_to: "/a-renamed.txt".into(),
        },
        RouteSummary::Remove {
            targets: SourceSummary {
                count: 1,
                representative: "/a.txt".into(),
            },
        },
        RouteSummary::Create {
            path: "/new-dir".into(),
        },
        RouteSummary::Undo {
            source_job: JobId::new(7),
        },
    ];
    for variant in variants {
        assert_eq!(round_trip(&variant), variant, "for {variant:?}");
    }
}
