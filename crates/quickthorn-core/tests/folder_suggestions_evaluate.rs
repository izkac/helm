//! Group 7: measured costs must come from the production picker.
#![allow(clippy::expect_used)]

use quickthorn_core::suggestions::{
    evaluate::{
        evaluate_scripted, evaluate_task, evaluate_trace, ReplayPicker, Scenario, TraceVisit,
    },
    recorded_gate, round_visits, VISIT_SATURATION,
};
use quickthorn_testkit::suggestions_corpus::generate;

fn visit(seq: u64, day: &str, path: &str) -> TraceVisit {
    TraceVisit {
        v: 1,
        seq,
        day: day.into(),
        session: 1,
        tab: 1,
        origin: "jump".into(),
        favorite: false,
        path: path.into(),
    }
}

fn disagreement() -> Scenario {
    let mut events = Vec::new();
    for seq in 1..=20 {
        events.push(visit(seq, "2026-01-01", "/work/old/src"));
    }
    for index in 0..6 {
        events.push(visit(
            21 + index,
            "2026-02-24",
            &format!("/work/new-{index}/src"),
        ));
    }
    events.push(visit(27, "2026-03-01", "/work/old/src"));
    Scenario {
        family: "fixture".into(),
        events,
    }
}

#[test]
fn eval_seed_reproduces_corpus_hash_and_all_metrics() {
    let gate = recorded_gate().expect("gate");
    let first = generate(&gate);
    let second = generate(&gate);
    assert_eq!(first, second);
    let a = evaluate_scripted(&first, gate.constants.half_life_days, &gate).expect("evaluate");
    let b = evaluate_scripted(&second, gate.constants.half_life_days, &gate).expect("evaluate");
    assert_eq!(a, b);
    assert_eq!(a.families.len(), gate.corpus.families.names().len());
    assert!(a.families.iter().all(|family| family.tasks > 0));
    assert_ne!(a.corpus_hash, "pending");
}

#[test]
fn eval_production_half_life_changes_measured_cost_and_recency_disagrees() {
    let gate = recorded_gate().expect("gate");
    let short = evaluate_scripted(&[disagreement()], 7, &gate).expect("evaluate");
    let long = evaluate_scripted(&[disagreement()], 30, &gate).expect("evaluate");
    assert_ne!(short.aggregate.f.mean_cost, long.aggregate.f.mean_cost);
    assert_ne!(long.aggregate.f.mean_cost, long.aggregate.r.mean_cost);
}

#[test]
fn eval_current_favorite_flag_defines_task_membership() {
    let gate = recorded_gate().expect("gate");
    let mut favorite = visit(1, "2026-01-01", "/work/former-favorite");
    favorite.favorite = true;
    favorite.origin = "history".into();
    let mut other = visit(2, "2026-01-01", "/work/other");
    other.origin = "history".into();
    let jump = visit(3, "2026-01-01", "/work/former-favorite");
    let expected = usize::from(!jump.favorite && jump.origin == gate.task.origin);
    let report = evaluate_scripted(
        &[Scenario {
            family: "fixture".into(),
            events: vec![favorite, other, jump],
        }],
        gate.constants.half_life_days,
        &gate,
    )
    .expect("evaluate");
    assert_eq!(report.families[0].tasks, expected);
}

#[test]
fn eval_cost_is_derived_from_picker_rows_and_prefix_ranks() {
    let gate = recorded_gate().expect("gate");
    let scenario = same_day_scenario("/work/b/src");
    let mut picker = ReplayPicker::new(30).expect("picker");
    for event in &scenario.events[..scenario.events.len() - 1] {
        picker.visit(event).expect("visit");
    }
    let target = scenario.events.last().expect("task");
    // Independently derived from Decision 12: equal visits/day sort by lossless
    // path, the invoking c is omitted from Suggested, then appears as a recent.
    // All three names are src, so every name prefix keeps the same order.
    let expected_rows = ["/work/a/src", "/work/b/src", "/work/c/src"];
    let mut expected = target.path.chars().count() + 1;
    if let Some(index) = expected_rows.iter().position(|path| *path == target.path) {
        expected = expected.min(index + 1);
    }
    let name = target.path.rsplit('/').next().expect("name");
    for length in gate.task.cost.prefix_from
        ..=gate
            .task
            .cost
            .prefix_through
            .min(name.chars().count() as u32)
    {
        if let Some(index) = expected_rows
            .iter()
            .take(gate.task.cost.prefix_page_size as usize)
            .position(|path| *path == target.path)
        {
            expected = expected.min(length as usize + index + 1);
        }
    }
    assert_eq!(
        evaluate_task(&picker, target, &gate).expect("cost").cost,
        expected as f64
    );
}

fn same_day_scenario(target: &str) -> Scenario {
    let mut events = ["/work/a/src", "/work/b/src", "/work/c/src"]
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let mut event = visit(index as u64 + 1, "2026-01-01", path);
            event.origin = "history".into();
            event
        })
        .collect::<Vec<_>>();
    events.push(visit(4, "2026-01-01", target));
    Scenario {
        family: "fixture".into(),
        events,
    }
}

fn expired_session() -> Vec<TraceVisit> {
    let mut a = visit(1, "2026-01-01", "/work/a");
    a.origin = "history".into();
    let mut b = visit(2, "2026-01-02", "/work/b");
    b.origin = "history".into();
    let mut jump = visit(3, "2026-02-03", "/work/a");
    jump.session = 2;
    vec![a, b, jump]
}

#[test]
fn fix_session_load_prunes_before_measuring_f_and_r() {
    let gate = recorded_gate().expect("gate");
    let events = expired_session();
    let fallback = (events.last().expect("task").path.chars().count() + 1) as f64;
    let trace = evaluate_trace(&events, 7, &gate).expect("replay");
    assert_eq!(trace.tasks, 1);
    assert_eq!(trace.metrics.f.mean_cost, fallback);
    assert_eq!(trace.metrics.r.mean_cost, fallback);
    let scripted = evaluate_scripted(
        &[Scenario {
            family: "fixture".into(),
            events,
        }],
        7,
        &gate,
    )
    .expect("scripted replay");
    assert_eq!(scripted.aggregate.f.mean_cost, fallback);
    assert_eq!(scripted.aggregate.r.mean_cost, fallback);
}

#[test]
fn fix_session_load_restarts_expired_visit_value() {
    let mut picker = ReplayPicker::new(7).expect("picker");
    for event in expired_session() {
        picker.visit(&event).expect("visit");
    }
    let initial_visit =
        round_visits(1.0_f64.min(f64::from(VISIT_SATURATION))).expect("rounded visit");
    assert_eq!(picker.records_for_test().len(), 1);
    assert_eq!(picker.records_for_test()[0].visits, initial_visit);
}

#[test]
fn fix_shared_order_perturbation_changes_workspace_and_evaluator() {
    use quickthorn_api::{FolderSearchArgs, PaneSide};
    use quickthorn_core::{with_reversed_folder_order_for_test, Workspace};
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{MountTable, ProviderKind, VPath};
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    let scenario = same_day_scenario("/work/a/src");
    let mut builder = FakeVfs::builder().dir("/start");
    for event in &scenario.events {
        builder = builder.dir(&event.path);
    }
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(builder.build().with_kind(ProviderKind::Local)),
    );
    let mut workspace = Workspace::new(
        mounts,
        VPath::parse("/start").expect("start"),
        VPath::root(),
    )
    .expect("workspace");
    for event in &scenario.events[..3] {
        workspace
            .navigate(PaneSide::Left, VPath::parse(&event.path).expect("path"))
            .expect("navigate");
        let session = workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .session();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
        workspace.record_successful_folder_visits();
    }
    let query_paths = || {
        workspace
            .folder_search(FolderSearchArgs::default())
            .expect("query")
            .rows
            .into_iter()
            .map(|row| row.path)
            .collect::<Vec<_>>()
    };
    let gate = recorded_gate().expect("gate");
    let normal_paths = query_paths();
    let normal = evaluate_trace(&scenario.events, 7, &gate).expect("replay");
    // Guards the shared path: a private ordering copy in replay would leave its
    // costs unchanged even when the production workspace order is perturbed.
    let (changed_paths, changed) = with_reversed_folder_order_for_test(|| {
        (
            query_paths(),
            evaluate_trace(&scenario.events, 7, &gate).expect("perturbed replay"),
        )
    });
    assert_ne!(
        normal_paths, changed_paths,
        "workspace must use the shared seam"
    );
    assert_eq!(normal.tasks, 1);
    assert_ne!(
        normal.metrics.f.mean_cost, changed.metrics.f.mean_cost,
        "evaluator must use shared production ordering"
    );
    assert_eq!(normal_paths, query_paths(), "perturbation must be scoped");
    assert_eq!(
        normal,
        evaluate_trace(&scenario.events, 7, &gate).expect("unperturbed replay")
    );
}
