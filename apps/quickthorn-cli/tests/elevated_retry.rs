#![allow(clippy::unwrap_used)]
#![cfg(all(
    debug_assertions,
    feature = "dev-fixtures",
    any(windows, target_os = "linux")
))]
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn invoke(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .current_dir(dir)
        .env("QUICKTHORN_SETTINGS_FILE", dir.join("settings.toml"))
        .args(args)
        .output()
        .unwrap()
}
fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap()
}
fn exercise(parked: bool, consent: &str) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    for folder in ["queue", "out"] {
        fs::create_dir(dir.join(folder)).unwrap();
    }
    fs::write(dir.join("source"), b"reviewed bytes").unwrap();
    let dst = dir.join("out/source");
    let mut args = vec![
        "copy",
        "source",
        "out",
        "--queue",
        "queue",
        "--wait",
        "--inject-access-denied",
        "--json",
    ];
    if parked {
        args.extend(["--on-error", "ask"]);
    }
    let failed = invoke(dir, &args);
    assert!(!failed.status.success(), "{failed:?}");
    assert!(!dst.exists());
    assert!(
        String::from_utf8_lossy(&failed.stdout).contains(if parked {
            "AwaitingDecision"
        } else {
            "CompletedWithErrors"
        }),
        "{failed:?}"
    );
    let mut retry = if parked {
        vec![
            "queue",
            "resolve-failure",
            "1",
            "--decision",
            "retry-elevated",
        ]
    } else {
        let errors = invoke(
            dir,
            &[
                "jobs",
                "errors",
                "1",
                "--queue",
                "queue",
                "--fake-elevation",
                "approve",
                "--json",
            ],
        );
        assert_eq!(
            json(&errors)["errors"][0]["elevation"]["eligibility"],
            "Eligible"
        );
        vec!["queue", "retry-elevated", "1", "--item", "0"]
    };
    retry.extend(["--queue", "queue", "--fake-elevation", consent, "--json"]);
    let mut dry = retry.clone();
    dry.push("--dry-run");
    let preview = invoke(dir, &dry);
    assert!(preview.status.success(), "{preview:?}");
    let plan = json(&preview);
    assert_eq!(plan["count"], 1);
    assert_eq!(plan["prompts"], 1);
    assert!(plan["actions"][0]["CopyFile"].is_object());
    assert!(!dst.exists());
    retry.extend(["--expect-digest", plan["digest"].as_str().unwrap()]);
    let applied = invoke(dir, &retry);
    let ok = consent == "approve";
    assert_eq!(applied.status.success(), ok, "{applied:?}");
    let audit = json(&applied);
    assert_eq!(audit["origin"], 1);
    assert_eq!(audit["job"], 2);
    assert_eq!(audit["digest"], plan["digest"]);
    if ok && !parked {
        let mut review = plan.clone();
        let copy = &mut review["actions"][0]["CopyFile"];
        assert!(copy["source"]["path"].as_str().unwrap().ends_with("source"));
        assert!(copy["destination"]["path"]
            .as_str()
            .unwrap()
            .ends_with("source"));
        copy["source"]["path"] = "SOURCE".into();
        copy["source"]["identity"] = "FINGERPRINT".into();
        copy["destination"]["path"] = "TARGET".into();
        copy["destination"]["parent"] = "FINGERPRINT".into();
        review["digest"] = "DIGEST".into();
        let mut result = audit.clone();
        result["digest"] = "DIGEST".into();
        assert!(result["ended"].as_u64().unwrap() >= result["started"].as_u64().unwrap());
        result["started"] = "START".into();
        result["ended"] = "END".into();
        insta::assert_snapshot!(
            "administrator_retry",
            serde_json::to_string_pretty(&(review, result)).unwrap()
        );
    }
    assert_eq!(
        audit["consent"],
        if ok { "Approved" } else { "ConsentDeclined" }
    );
    assert_eq!(
        audit["outcomes"][0],
        if ok { "Done" } else { "NotAttempted" }
    );
    if ok {
        assert_eq!(fs::read(&dst).unwrap(), b"reviewed bytes");
    } else {
        assert!(!dst.exists());
    }
    let history = json(&invoke(
        dir,
        &["queue", "history", "--queue", "queue", "--json"],
    ));
    let jobs = history["jobs"].as_array().unwrap();
    let linked = jobs.iter().find(|job| job["id"] == 2).unwrap();
    assert_eq!(linked["elevation"], audit);
    assert_eq!(linked["retry_of"], 1);
    if ok {
        let undo = invoke(dir, &["undo", "--queue", "queue", "--json", "--list"]);
        assert!(
            format!("{undo:?}").contains("administrator rights"),
            "{undo:?}"
        );
    }
}
#[test]
fn approve() {
    exercise(false, "approve");
}
#[test]
fn decline() {
    exercise(false, "decline");
}
#[test]
fn parked() {
    exercise(true, "approve");
}

#[test]
fn disabling_administrator_retry_refuses_review_and_apply() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    for folder in ["queue", "out"] {
        fs::create_dir(dir.join(folder)).unwrap();
    }
    fs::write(dir.join("source"), b"keep").unwrap();
    let failed = invoke(
        dir,
        &[
            "copy",
            "source",
            "out",
            "--queue",
            "queue",
            "--wait",
            "--inject-access-denied",
            "--json",
        ],
    );
    assert_eq!(json(&failed)["state"], "CompletedWithErrors");
    let field = "safety.offer_elevated_retry";
    let settings = |value: &str| {
        invoke(
            dir,
            &[
                "settings",
                "--store",
                "settings.toml",
                "set",
                field,
                value,
                "--json",
            ],
        )
    };
    let disabled = settings("false");
    assert!(disabled.status.success(), "{disabled:?}");
    let saved = fs::read(dir.join("settings.toml")).unwrap();
    assert!(!settings("no-such-value").status.success());
    assert_eq!(fs::read(dir.join("settings.toml")).unwrap(), saved);
    let response = invoke(
        dir,
        &[
            "jobs",
            "errors",
            "1",
            "--queue",
            "queue",
            "--json",
            "--fake-elevation",
            "approve",
        ],
    );
    assert_eq!(
        json(&response)["errors"][0]["elevation"]["eligibility"]["Ineligible"]["reason"],
        "DisabledBySetting"
    );
    let mut args = vec![
        "queue",
        "retry-elevated",
        "1",
        "--queue",
        "queue",
        "--json",
        "--fake-elevation",
        "approve",
    ];
    for _ in 0..2 {
        let refusal = invoke(dir, &args);
        assert!(
            !refusal.status.success()
                && String::from_utf8_lossy(&refusal.stderr).contains("DisabledBySetting"),
            "{refusal:?}"
        );
        assert!(!dir.join("out/source").exists());
        args.push("--dry-run");
    }
}
