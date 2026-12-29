//! Task 1.4: the compiled default stays tied to the pre-registered gate.
#![allow(clippy::expect_used)]

use std::collections::BTreeSet;

use quickthorn_core::suggestions::{
    parse_gate, recorded_gate, GateError, GateVerdict, DEFAULT_FOLDER_SUGGESTIONS,
    EMPTY_VIEW_SECTION_SIZE, HALF_LIFE_DAYS, RECORD_CAP, SCORE_FLOOR,
};

#[test]
fn compiled_default_matches_recorded_gate() {
    let record = recorded_gate().expect("recorded gate parses");
    assert_eq!(record.scripted.status, GateVerdict::Fail);
    if record.scripted.status == GateVerdict::Fail {
        assert_eq!(record.verdict, GateVerdict::Fail);
        assert!(!std::hint::black_box(DEFAULT_FOLDER_SUGGESTIONS));
    }
    assert_eq!(
        DEFAULT_FOLDER_SUGGESTIONS,
        record.verdict == GateVerdict::Pass
    );
    assert_eq!(record.constants.half_life_days, HALF_LIFE_DAYS);
    assert_eq!(record.constants.floor, SCORE_FLOOR);
    assert_eq!(record.constants.cap, RECORD_CAP);
    assert_eq!(record.constants.section_size, EMPTY_VIEW_SECTION_SIZE);
    assert_eq!(record.corpus.seed, 20260929);
    assert_eq!(record.thresholds.half_life_sweep.len(), 3);
    assert_eq!(
        record
            .thresholds
            .half_life_sweep
            .iter()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([7, 14, 30])
    );
    assert_eq!(record.thresholds.half_life_chosen_on, "scripted");
    assert_eq!(record.thresholds.scripted.overall_f_over_r_max, 0.90);
    assert_eq!(record.thresholds.scripted.family_f_over_r_max, 1.05);
    assert_eq!(record.thresholds.trace.f_over_r_max, 0.95);
    assert_eq!(record.thresholds.trace.min_days, 14);
    assert_eq!(record.thresholds.trace.min_tasks, 300);
    assert_eq!(record.thresholds.trace.bootstrap.confidence, 0.95);
    assert_eq!(record.thresholds.trace.bootstrap.resamples, 2_000);
    assert_eq!(record.thresholds.trace.bootstrap.statistic, "mean(F - R)");
    assert_eq!(record.thresholds.trace.bootstrap.upper_bound_below, 0.0);
    assert_eq!(
        record.corpus.families.names(),
        BTreeSet::from([
            "context-switch",
            "duplicate-names",
            "exploration-bursts",
            "favorites-overlap",
            "many-sessions",
            "periodic",
            "steady-working-set",
        ])
    );
}

/// The parameters the coordinator settled before ranking code existed
/// (design.md, "Gate parameters settled before ranking code"). Changing one
/// changes the pre-registration, so it must fail here and be edited on purpose.
#[test]
fn settled_corpus_parameters_stay_pre_registered() {
    let record = recorded_gate().expect("recorded gate parses");
    let families = &record.corpus.families;
    let steady = &families.steady_working_set;
    let switch = &families.context_switch;
    assert_eq!((switch.set_a_size, switch.set_b_size), (8, 8));
    assert_eq!(switch.set_a_size, steady.projects);
    assert_eq!(switch.zipf, steady.zipf);
    assert_eq!(switch.one_off_noise_percent, steady.one_off_noise_percent);
    let periodic = &families.periodic;
    assert_eq!(
        (periodic.monthly_day, periodic.monthly_period_days),
        (15, 30)
    );
    assert_eq!(periodic.monthly_visits, periodic.weekly_visits);
    let bursts = &families.exploration_bursts;
    assert_eq!(bursts.burst_days, vec![12, 27, 41, 55]);
    assert_eq!(bursts.burst_days.len(), bursts.burst_day_count as usize);
    assert_eq!(record.trace.final_marker_line, r#"{"v":1,"end":"limit"}"#);
}

#[test]
fn malformed_gate_record_is_a_typed_error() {
    let err = parse_gate("verdict = \"pending\"\nextra = true\n").expect_err("unknown field");
    match err {
        GateError::Malformed { reason } => {
            assert!(
                reason.contains("extra"),
                "the typed error should name the unknown field, got {reason}"
            );
        }
    }
}

#[test]
fn recorded_results_reject_unknown_nested_fields() {
    let source = include_str!("../folder-suggestions-gate.toml").replace("\r\n", "\n");
    for table in ["scripted", "scripted.aggregate.f", "real_trace"] {
        let header = format!("[{table}]\n");
        assert!(source.contains(&header), "missing result table {table}");
        let unknown = source.replacen(&header, &format!("{header}unexpected = true\n"), 1);
        assert!(parse_gate(&unknown).is_err(), "unknown field in {table}");
    }
}
