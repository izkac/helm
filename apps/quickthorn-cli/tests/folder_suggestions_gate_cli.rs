//! Aggregate-only gate CLI, including reproducibility against the stored record.
#![allow(clippy::expect_used)]

use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["suggestions", "evaluate"])
        .args(args)
        .output()
        .expect("CLI")
}

fn scenario(dir: &Path, pass: bool) -> Vec<String> {
    let paths = [
        "/sensitive-fixture/hot/src".to_owned(),
        "/sensitive-fixture/other/src".to_owned(),
    ];
    let mut visits = Vec::new();
    for _ in 0..50 {
        visits.push(("history", paths[0].clone()));
    }
    if pass {
        for i in 0..10 {
            visits.push(("history", format!("/sensitive-fixture/noise-{i}/src")));
        }
    } else {
        visits.push(("history", paths[1].clone()));
    }
    visits.push(("jump", paths[0].clone()));
    let lines = visits.iter().enumerate().map(|(i,(origin,path))| json!({"v":1,"seq":i+1,"day":"2026-01-01","session":1,"tab":1,"origin":origin,"favorite":false,"path":path}).to_string()).collect::<Vec<_>>().join("\n");
    fs::write(dir.join("private-scenario-name.jsonl"), lines).expect("fixture");
    visits.into_iter().map(|(_, path)| path).collect()
}

#[test]
fn cli_verdict_pass_and_fail_both_exit_zero_and_never_echo_paths_or_names() {
    for pass in [true, false] {
        let dir = tempfile::tempdir().expect("temp");
        let paths = scenario(dir.path(), pass);
        for json in [true, false] {
            let mut args = vec!["--scenarios", dir.path().to_str().expect("UTF8")];
            if json {
                args.push("--json");
            }
            let output = run(&args);
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let text = String::from_utf8(output.stdout).expect("UTF8");
            for path in &paths {
                assert!(!text.contains(path));
                assert!(!text.contains("sensitive-fixture"));
            }
            assert!(!text.contains("private-scenario-name"));
            if json {
                let value: Value = serde_json::from_str(&text).expect("JSON");
                assert_eq!(
                    value["scripted"]["status"],
                    if pass { "pass" } else { "fail" }
                );
                assert_eq!(value["verdict"], if pass { "pending" } else { "fail" });
                assert!(
                    value["scripted"]["aggregate"]["f"]["mean_cost"]
                        .as_f64()
                        .expect("cost")
                        > 0.0
                );
            } else {
                assert!(text.contains("F="));
                assert!(text.contains("8b="));
                assert!(text.contains("hit@5="));
                assert!(text.contains("MRR="));
            }
        }
    }
}

#[test]
fn cli_usage_and_io_errors_are_nonzero() {
    assert!(!run(&["--half-life", "0"]).status.success());
    let dir = tempfile::tempdir().expect("temp");
    assert!(!run(&[
        "--trace",
        dir.path().join("missing.jsonl").to_str().expect("UTF8"),
        "--json"
    ])
    .status
    .success());
}

#[test]
fn cli_reads_a_bounded_trace_and_reports_insufficient() {
    let dir = tempfile::tempdir().expect("temp");
    let paths = scenario(dir.path(), true);
    let trace = dir.path().join("private-scenario-name.jsonl");
    let output = run(&["--trace", trace.to_str().expect("UTF8"), "--json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).expect("UTF8");
    for path in paths {
        assert!(!text.contains(&path));
    }
    let report: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(report["trace"]["status"], "insufficient");
    assert_eq!(report["verdict"], "fail");
    assert!(report["trace"]["tasks"].as_u64().expect("tasks") > 0);
    fs::write(&trace, "{\"v\":1,\"path\":\"secret\"}").expect("invalid trace");
    let output = run(&["--trace", trace.to_str().expect("UTF8"), "--json"]);
    assert!(!output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("secret"));
}

#[test]
fn trace_sufficient_aggregates_are_private_and_cannot_overturn_scripted_fail() {
    let gate = quickthorn_core::suggestions::recorded_gate().expect("gate");
    let days = gate.thresholds.trace.min_days;
    let tasks_per_day = gate.thresholds.trace.min_tasks.div_ceil(days);
    let hot = "/sensitive-trace/hot/src".to_owned();
    let mut paths = vec![hot.clone()];
    paths.extend((0..10).map(|i| format!("/sensitive-trace/noise-{i}/src")));
    let mut visits = Vec::new();
    for day in 1..=days {
        let mut append = |origin: &str, path: &str| {
            visits.push(
                json!({"v":1,"seq":visits.len()+1,
                "day":format!("2026-01-{day:02}"),"session":day,"tab":1,
                "origin":origin,"favorite":false,"path":path})
                .to_string(),
            );
        };
        for _ in 0..50 {
            append("history", &hot);
        }
        for _ in 0..tasks_per_day {
            for path in &paths[1..] {
                append("history", path);
            }
            append("jump", &hot);
        }
    }
    let dir = tempfile::tempdir().expect("temp");
    let trace = dir.path().join("private-trace.jsonl");
    fs::write(&trace, visits.join("\n")).expect("trace");
    let output = run(&["--trace", trace.to_str().expect("UTF8"), "--json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).expect("UTF8");
    for path in &paths {
        assert!(!text.contains(path));
    }
    assert!(!text.contains("sensitive-trace"));
    assert!(!text.contains("private-trace"));
    let report: Value = serde_json::from_str(&text).expect("JSON");
    let measured = &report["trace"];
    assert_eq!(measured["days"], days);
    assert_eq!(measured["tasks"], days * tasks_per_day);
    assert_eq!(measured["status"], "pass");
    for policy in ["f", "r", "session_only"] {
        for metric in ["mean_cost", "hit_at_5", "mrr"] {
            assert!(measured["metrics"][policy][metric].as_f64().is_some());
        }
        assert!(
            measured["metrics"][policy]["mean_cost"]
                .as_f64()
                .expect("cost")
                > 0.0
        );
    }
    let interval = measured["mean_difference_interval"]
        .as_array()
        .expect("interval");
    let lower = interval[0].as_f64().expect("lower");
    let upper = interval[1].as_f64().expect("upper");
    assert!(lower <= upper && upper < gate.thresholds.trace.bootstrap.upper_bound_below);
    assert_eq!(measured["bootstrap_seed"], gate.corpus.seed);
    assert_eq!(
        measured["bootstrap_resamples"],
        gate.thresholds.trace.bootstrap.resamples
    );
    assert_eq!(
        measured["bootstrap_confidence"],
        gate.thresholds.trace.bootstrap.confidence
    );
    assert_eq!(report["half_life_days"], gate.constants.half_life_days);
    assert_eq!(
        report["verdict"], "fail",
        "a passing trace cannot overturn the scripted fail"
    );
}

#[test]
fn scripted_metrics_reproduce_recorded_gate_within_tolerance() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/quickthorn-core/folder-suggestions-gate.toml"
    ))
    .expect("record");
    let record: toml::Value = toml::from_str(&text).expect("TOML");
    assert_ne!(
        record["scripted"]["status"].as_str(),
        Some("pending"),
        "task 7.3 must record the scripted measurement"
    );
    let expected = serde_json::to_value(&record["scripted"]).expect("record JSON");
    let output = run(&["--scenarios", "builtin", "--json"]);
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON");
    let actual = &report["scripted"];
    assert_eq!(report["half_life_days"], expected["half_life_days"]);
    assert_eq!(report["verdict"], "fail");
    assert_eq!(actual["status"], expected["status"]);
    assert_eq!(actual["corpus_hash"], expected["corpus_hash"]);
    assert_eq!(actual["evaluator_version"], expected["evaluator_version"]);
    let compare = |a: &Value, b: &Value| {
        for policy in ["f", "r", "session_only"] {
            for metric in ["mean_cost", "hit_at_5", "mrr"] {
                let a = a[policy][metric].as_f64().expect("metric");
                let b = b[policy][metric].as_f64().expect("recorded metric");
                assert!((a - b).abs() <= 1e-3, "{policy}.{metric}: {a} != {b}");
            }
        }
    };
    compare(&actual["aggregate"], &expected["aggregate"]);
    let a = actual["families"].as_array().expect("families");
    let b = expected["families"].as_array().expect("recorded families");
    assert_eq!(a.len(), b.len());
    for (a, b) in a.iter().zip(b) {
        assert_eq!(a["family"], b["family"]);
        assert_eq!(a["tasks"], b["tasks"]);
        compare(&a["metrics"], &b["metrics"]);
    }
}
