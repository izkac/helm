use std::cell::Cell;
use std::path::Path;

use chrono::{DateTime, TimeDelta, Utc};
use quickthorn_api::ManagedLeaseState;
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::VPath;

use super::config::{Documents, Pin};
use super::plan::{
    allows_quarantine, decide, CheckName, CheckStatus, FolderFacts, GitIssue, LeaseProcess,
    Platform, ProbeFacts, ProcessFact, ProcessSnapshot, Verdict, WalkFacts,
};
use super::report::{blank, Inspection};
use crate::{clock::test_support::LocalTestWallClock, WallClock};

#[test]
fn expired_bound_lease_is_the_only_folder_that_needs_probes() {
    let created = DateTime::from_timestamp(1_750_000_000, 0).unwrap();
    let mut documents = Documents::default();
    documents.portable.pin.push(Pin {
        path: Path::new("/user-pinned").into(),
        identity: None,
    });
    let config = documents
        .validate(Path::new("planner-fixture-data"))
        .unwrap();
    let default_lifetime = TimeDelta::days(i64::from(config.kinds["tmp"].unwrap()));
    let expiry = created + default_lifetime;
    let extended_expiry = expiry + TimeDelta::days(1);
    let clock = LocalTestWallClock::at(expiry.timestamp() - 1);
    let now = || DateTime::from_timestamp(clock.now_unix_seconds(), 0).unwrap();

    let lease =
        |kind: &str, path: Option<&str>, pinned: bool, retain_until: Option<DateTime<Utc>>| {
            let mut note = serde_json::json!({
                "schema": "quickthorn.lease/v1",
                "created": created.to_rfc3339(),
                "kind": kind,
                "producer": "planner-test",
                "pin": pinned,
            });
            if let Some(path) = path {
                note["path"] = serde_json::json!(path);
            }
            if let Some(retain_until) = retain_until {
                note["retainUntil"] = serde_json::json!(retain_until.to_rfc3339());
            }
            serde_json::to_vec(&note).unwrap()
        };
    let vfs = FakeVfs::builder()
        .dir("/expired")
        .dir("/extended")
        .dir("/invalid")
        .dir("/copied")
        .dir("/unbound")
        .dir("/cache")
        .dir("/pinned")
        .dir("/user-pinned")
        .dir("/keep")
        .file_with_content(
            "/expired/.quickthorn-lease.json",
            lease("tmp", Some("/expired"), false, None),
        )
        .file_with_content(
            "/extended/.quickthorn-lease.json",
            lease("tmp", Some("/extended"), false, Some(extended_expiry)),
        )
        .dir("/missing")
        .file_with_content("/invalid/.quickthorn-lease.json", "{}")
        .file_with_content(
            "/copied/.quickthorn-lease.json",
            lease("tmp", Some("/expired"), false, None),
        )
        .file_with_content(
            "/unbound/.quickthorn-lease.json",
            lease("tmp", None, false, None),
        )
        .file_with_content(
            "/cache/.quickthorn-lease.json",
            lease("cache", Some("/cache"), false, None),
        )
        .file_with_content(
            "/pinned/.quickthorn-lease.json",
            lease("tmp", Some("/pinned"), true, None),
        )
        .file_with_content(
            "/user-pinned/.quickthorn-lease.json",
            lease("tmp", Some("/user-pinned"), false, None),
        )
        .file_with_content(
            "/keep/.quickthorn-lease.json",
            lease("tmp", Some("/keep"), false, None),
        )
        .file("/keep/.keep", 0)
        .build();
    let calls = Cell::new(0);
    let verdict_with = |name: &str, patterns: &[String]| {
        let mut relative = VPath::root();
        relative.push(name.into());
        let path_string = format!("/{name}");
        let path = Path::new(&path_string);
        let mut report = blank(path);
        let now: DateTime<Utc> = now();
        let notes = Inspection {
            provider: &vfs,
            documents: &documents,
            config: &config,
            root: None,
            now,
        }
        .inspect_notes(&relative, path, &mut report);
        decide(
            FolderFacts {
                path,
                report: &report,
                lease_process: notes.lease_process,
                pin_error: notes.pin_error.as_deref(),
                identity_available: true,
                allow_quarantine: allows_quarantine(&config, report.kind.as_deref()),
            },
            Platform::Windows,
            now,
            patterns,
            || {
                calls.set(calls.get() + 1);
                safe_probes(created)
            },
        )
        .verdict
    };
    let verdict = |name| verdict_with(name, &[]);

    assert_eq!(verdict("expired"), Verdict::Keep);
    assert_eq!(calls.get(), 0);
    clock.advance(1);
    assert_eq!(verdict("expired"), Verdict::Keep);
    assert_eq!(calls.get(), 0);
    clock.advance(1);
    let cases = [
        ("expired", Verdict::Quarantine),
        ("extended", Verdict::Keep),
        ("missing", Verdict::ReportOnly),
        ("invalid", Verdict::ReportOnly),
        ("copied", Verdict::ReportOnly),
        ("unbound", Verdict::ReportOnly),
        ("cache", Verdict::Keep),
        ("pinned", Verdict::Keep),
        ("user-pinned", Verdict::Keep),
        ("keep", Verdict::Keep),
    ];
    for (name, expected) in cases {
        assert_eq!(verdict(name), expected, "{name}");
    }
    let candidates = cases
        .iter()
        .filter(|(_, verdict)| *verdict == Verdict::Quarantine)
        .count();
    assert_eq!(calls.get(), candidates);
    clock.advance((extended_expiry - now()).num_seconds() - 1);
    assert_eq!(verdict("extended"), Verdict::Keep);
    assert_eq!(calls.get(), candidates);
    clock.advance(2);
    assert_eq!(verdict("extended"), Verdict::Quarantine);
    assert_eq!(calls.get(), candidates + 1);
    clock.advance(TimeDelta::days(365).num_seconds());
    assert_eq!(verdict("cache"), Verdict::Keep);
    assert_eq!(calls.get(), candidates + 1);
    assert_eq!(verdict_with("expired", &["EXPIRED".into()]), Verdict::Keep);
}

fn safe_probes(modified: DateTime<Utc>) -> ProbeFacts {
    ProbeFacts {
        walk: Ok(WalkFacts {
            bytes: 0,
            newest_modified: Some(modified),
            confinement_issues: Vec::new(),
        }),
        processes: Ok(ProcessSnapshot::default().into()),
        git: Ok(Vec::new()),
    }
}

#[test]
fn only_kinds_with_retention_allow_quarantine() {
    let mut config = Documents::default()
        .validate(Path::new("planner-fixture-data"))
        .unwrap();
    config.kinds.insert("bench".into(), Some(3));
    config.kinds.insert("saved".into(), None);
    assert!(allows_quarantine(&config, Some("bench")));
    assert!(!allows_quarantine(&config, Some("saved")));

    let path = Path::new("/saved-job");
    let now = DateTime::from_timestamp(1_750_000_000, 0).unwrap();
    let mut report = blank(path);
    report.state = ManagedLeaseState::Bound;
    report.kind = Some("saved".into());
    report.retain_until = Some((now - TimeDelta::days(1)).to_rfc3339());
    assert_eq!(
        decide(
            FolderFacts {
                path,
                report: &report,
                lease_process: None,
                pin_error: None,
                identity_available: true,
                allow_quarantine: allows_quarantine(&config, report.kind.as_deref())
            },
            Platform::Windows,
            now,
            &[],
            || panic!("a protected kind must skip probes"),
        )
        .verdict,
        Verdict::Keep
    );
}

#[test]
fn never_touch_matches_the_whole_name_with_case_insensitive_wildcards() {
    let path = Path::new("/parent/Build-007");
    let now = DateTime::from_timestamp(1_750_000_000, 0).unwrap();
    let old = now - TimeDelta::days(1);
    let mut report = blank(path);
    report.state = ManagedLeaseState::Bound;
    report.retain_until = Some(old.to_rfc3339());
    for (pattern, expected) in [
        ("BUILD-007", Verdict::Keep),
        ("bUiLd-?0*", Verdict::Keep),
        ("build", Verdict::Quarantine),
        ("parent", Verdict::Quarantine),
    ] {
        let decision = decide(
            FolderFacts {
                path,
                report: &report,
                lease_process: None,
                pin_error: None,
                identity_available: true,
                allow_quarantine: true,
            },
            Platform::Windows,
            now,
            &[pattern.to_owned()],
            || safe_probes(old),
        );
        assert_eq!(decision.verdict, expected, "{pattern}");
        if expected == Verdict::Keep {
            assert_eq!(decision.checks[&CheckName::NeverTouch], CheckStatus::Failed);
            assert!(decision
                .reasons
                .iter()
                .any(|reason| reason.contains(pattern)));
        }
    }
}

#[test]
fn processes_match_the_lease_start_second_and_keep_folders_with_unavailable_checks() {
    let path = Path::new("/job");
    let now = DateTime::from_timestamp(1_750_000_000, 0).unwrap();
    let old = now - TimeDelta::days(1);
    let mut report = blank(path);
    report.state = ManagedLeaseState::Bound;
    report.ended = Some(old.to_rfc3339());
    report.retain_until = Some(old.to_rfc3339());
    let lease = LeaseProcess {
        pid: 321,
        started: old,
    };
    let evaluate = |platform, probes| {
        decide(
            FolderFacts {
                path,
                report: &report,
                lease_process: Some(lease),
                pin_error: None,
                identity_available: true,
                allow_quarantine: true,
            },
            platform,
            now,
            &[],
            || probes,
        )
    };
    let process = |started: DateTime<Utc>| ProcessFact {
        pid: lease.pid,
        started: Some(started.into()),
        executable: Some("/usr/bin/tool".into()),
        cwd: Some("/different".into()),
    };
    let mut probes = safe_probes(old);
    probes.processes = Ok(ProcessSnapshot {
        processes: vec![process(old + TimeDelta::milliseconds(500))],
        uninspected: 0,
    }
    .into());
    let active = evaluate(Platform::Windows, probes);
    assert_eq!(active.verdict, Verdict::Keep);
    assert_eq!(active.checks[&CheckName::InUse], CheckStatus::Failed);
    assert_eq!(active.checks[&CheckName::OpenFiles], CheckStatus::AtApply);

    let mut probes = safe_probes(old);
    probes.processes = Ok(ProcessSnapshot {
        processes: vec![process(old + TimeDelta::seconds(1))],
        uninspected: 1,
    }
    .into());
    let reused = evaluate(Platform::Linux, probes);
    assert_eq!(reused.verdict, Verdict::Quarantine);
    assert_eq!(reused.checks[&CheckName::InUse], CheckStatus::BestEffort);
    assert_eq!(reused.checks[&CheckName::Confinement], CheckStatus::Passed);
    assert_eq!(reused.checks[&CheckName::Git], CheckStatus::Passed);
    assert_eq!(
        reused.checks[&CheckName::OpenFiles],
        CheckStatus::BestEffort
    );

    let mut probes = safe_probes(now);
    probes.processes = Err("the process list is unavailable".into());
    probes.git = Ok(vec![GitIssue::Dirty, GitIssue::Unpushed]);
    probes
        .walk
        .as_mut()
        .unwrap()
        .confinement_issues
        .push("This folder contains a link.".into());
    let blocked = evaluate(Platform::Linux, probes);
    assert_eq!(blocked.verdict, Verdict::Keep);
    assert_eq!(blocked.checks[&CheckName::InUse], CheckStatus::CouldNotRun);
    for check in [CheckName::Confinement, CheckName::OpenFiles, CheckName::Git] {
        assert_eq!(blocked.checks[&check], CheckStatus::Failed);
    }
    for word in [
        "process list is unavailable",
        "link",
        "recently",
        "uncommitted",
        "commits or saved changes that are not on any remote",
    ] {
        assert!(
            blocked.reasons.iter().any(|reason| reason.contains(word)),
            "{word}: {:?}",
            blocked.reasons
        );
    }
}

#[test]
fn a_process_path_blocks_only_the_folder_containing_it() {
    let path = Path::new("/job");
    let now = DateTime::from_timestamp(1_750_000_000, 0).unwrap();
    let old = now - TimeDelta::days(1);
    let mut report = blank(path);
    report.state = ManagedLeaseState::Bound;
    report.retain_until = Some(old.to_rfc3339());

    for (cwd, executable, verdict) in [
        ("/job", "/bin/tool", Verdict::Keep),
        ("/other", "/job/bin/tool", Verdict::Keep),
        ("/job-next", "/job-next/bin/tool", Verdict::Quarantine),
    ] {
        let mut probes = safe_probes(old);
        probes.processes = Ok(ProcessSnapshot {
            processes: vec![ProcessFact {
                pid: 321,
                started: Some(old.into()),
                executable: Some(executable.into()),
                cwd: Some(cwd.into()),
            }],
            uninspected: 0,
        }
        .into());
        assert_eq!(
            decide(
                FolderFacts {
                    path,
                    report: &report,
                    lease_process: None,
                    pin_error: None,
                    identity_available: true,
                    allow_quarantine: true
                },
                Platform::Macos,
                now,
                &[],
                || probes,
            )
            .verdict,
            verdict,
            "{cwd}, {executable}",
        );
    }
}

#[test]
fn a_single_check_that_could_not_run_keeps_an_otherwise_safe_folder() {
    let path = Path::new("/job");
    let now = DateTime::from_timestamp(1_750_000_000, 0).unwrap();
    let old = now - TimeDelta::days(1);
    let mut report = blank(path);
    report.state = ManagedLeaseState::Bound;
    report.retain_until = Some(old.to_rfc3339());
    let facts = |identity_available| FolderFacts {
        path,
        report: &report,
        lease_process: None,
        pin_error: None,
        identity_available,
        allow_quarantine: true,
    };
    let safe = decide(facts(true), Platform::Windows, now, &[], || {
        safe_probes(old)
    });
    assert_eq!(safe.verdict, Verdict::Quarantine);

    type Break = fn(&mut ProbeFacts);
    let breaks: [(CheckName, Break); 3] = [
        (CheckName::Confinement, |probes| {
            probes.walk = Err("walk failed".into())
        }),
        (CheckName::InUse, |probes| {
            probes.processes = Err("snapshot failed".into())
        }),
        (CheckName::Git, |probes| {
            probes.git = Err("git failed".into())
        }),
    ];
    for (broken, apply) in breaks {
        let mut probes = safe_probes(old);
        apply(&mut probes);
        let decision = decide(facts(true), Platform::Windows, now, &[], || probes);
        assert_eq!(decision.verdict, Verdict::Keep, "{broken:?}");
        assert_eq!(decision.checks[&broken], CheckStatus::CouldNotRun);
        for (name, status) in &decision.checks {
            if *name != broken {
                assert_eq!(*status, safe.checks[name], "{broken:?} changed {name:?}");
            }
        }
    }

    // A folder that is already kept needs no probes.
    let calls = Cell::new(0);
    let counted = || {
        calls.set(calls.get() + 1);
        safe_probes(old)
    };
    let no_identity = decide(facts(false), Platform::Windows, now, &[], counted);
    assert_eq!(no_identity.verdict, Verdict::Keep);
    let protected = decide(
        facts(true),
        Platform::Windows,
        now,
        &["JOB".into()],
        counted,
    );
    assert_eq!(protected.verdict, Verdict::Keep);
    assert_eq!(calls.get(), 0);
}
