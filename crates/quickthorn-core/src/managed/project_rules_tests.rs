use std::fs;
use std::path::Path;
use std::time::{Duration as StdDuration, SystemTime};

use chrono::{Duration, Utc};
use quickthorn_api::{
    ManagedCheck, ManagedCheckStatus, ManagedReportQuery, ManagedVerdict,
    PROJECT_PLACES_MAX_FILE_BYTES,
};
use quickthorn_platform::cleanup_walk::CleanupWalk;
use quickthorn_platform::process_probe::{ProcessProbe, ProcessProbeError, ProcessSnapshot};

use super::config::{Documents, LOCAL, PORTABLE};
use super::lease::Lease;
use super::project_rules::{discover_for_folder, parse_project_rules, ProjectRulesDiscovery};
use super::ManagedStore;

struct EmptyProbe;

impl ProcessProbe for EmptyProbe {
    fn snapshot(&self) -> Result<ProcessSnapshot, ProcessProbeError> {
        Ok(ProcessSnapshot::default())
    }
}

fn old_walk(_path: &Path) -> Result<CleanupWalk, String> {
    Ok(CleanupWalk {
        bytes: 128,
        newest_modified: SystemTime::now().checked_sub(StdDuration::from_secs(3600)),
        change_fingerprint: 0,
        confinement_issues: Vec::new(),
        git_trees: Vec::new(),
        git_repository_without_worktree: false,
    })
}

fn default_config() -> super::config::Config {
    let dir = tempfile::tempdir().unwrap();
    Documents::default().validate(dir.path()).unwrap()
}

fn write_project_file(project_root: &Path, content: &str) {
    let quickthorn_dir = project_root.join(".quickthorn");
    fs::create_dir_all(&quickthorn_dir).unwrap();
    fs::write(quickthorn_dir.join("managed.toml"), content).unwrap();
}

fn setup_store_with_root(root_path: &Path) -> (tempfile::TempDir, ManagedStore) {
    let cfg_dir = tempfile::tempdir().unwrap();
    let root_str = root_path.to_string_lossy().replace('\\', "\\\\");
    fs::write(
        cfg_dir.path().join(PORTABLE),
        "version = 1\n[[root]]\nid = \"work\"\nmode = \"allocate\"\n",
    )
    .unwrap();
    fs::write(
        cfg_dir.path().join(LOCAL),
        format!("version = 1\n[paths]\nwork = \"{root_str}\"\n"),
    )
    .unwrap();
    let store = ManagedStore::at(cfg_dir.path().to_path_buf());
    (cfg_dir, store)
}

fn write_expired_bound_lease(folder: &Path, kind: &str, age_days: i64) {
    fs::create_dir_all(folder).unwrap();
    let created = Utc::now() - Duration::days(age_days);
    let mut lease = Lease::for_session(
        folder.to_string_lossy().into_owned(),
        kind.to_owned(),
        Some("test".into()),
        "sess-1".into(),
        "test-producer",
        created,
        None,
    )
    .expect("create lease");
    lease.end(created + Duration::minutes(1)).unwrap();
    super::actions::new_lease_file(folder, &lease).unwrap();
}

#[test]
fn loader_accepts_allowed_keys_and_rejects_disallowed_or_unknown_keys() {
    let config = default_config();
    let valid = r#"
version = 1
profiles = ["cargo", "node"]
never_touch = ["fixtures/golden"]

[retention]
tmp = 7
scratch = 14

[[folder]]
path = "tmp/artifacts"
kind = "evidence"
retain_days = 45
never_touch = false
"#;
    let doc = parse_project_rules(valid.as_bytes(), &config, None)
        .expect("valid protection-only project rules should parse");
    assert_eq!(doc.version, 1);
    assert_eq!(doc.profiles, vec!["cargo", "node"]);
    assert_eq!(doc.never_touch, vec!["fixtures/golden"]);
    assert_eq!(doc.retention.get("tmp"), Some(&7));
    assert_eq!(doc.retention.get("scratch"), Some(&14));
    assert_eq!(doc.folder.len(), 1);
    assert_eq!(doc.folder[0].path, "tmp/artifacts");
    assert_eq!(doc.folder[0].kind.as_deref(), Some("evidence"));
    assert_eq!(doc.folder[0].retain_days, Some(45));

    let disallowed_cases = [
        ("root enrollment", "version = 1\n[[root]]\nid = 'r'\n"),
        ("env vars", "version = 1\n[env]\nFOO = 'bar'\n"),
        ("command/program", "version = 1\ncommand = ['sh']\n"),
        ("auto_quarantine", "version = 1\nauto_quarantine = true\n"),
        ("auto_purge", "version = 1\nauto_purge = true\n"),
        ("unknown top key", "version = 1\nsurprise = 123\n"),
        (
            "unknown folder key",
            "version = 1\n[[folder]]\npath = 'tmp'\naction = 'purge'\n",
        ),
        ("wrong version", "version = 2\n"),
    ];
    for (label, text) in disallowed_cases {
        let err = parse_project_rules(text.as_bytes(), &config, None)
            .expect_err(&format!("{label} must be rejected"));
        assert!(!err.is_empty(), "{label} must return diagnostics");
    }
}

#[test]
fn loader_rejects_absolute_paths_parent_traversal_and_oversized_files() {
    let config = default_config();
    let bad_paths = [
        "../other",
        "sub/../../escape",
        "/etc/passwd",
        "C:/Windows/System32",
        r"foo\bar",
        "~/secret",
    ];
    for bad in bad_paths {
        let folder_toml = format!("version = 1\n[[folder]]\npath = {bad:?}\nkind = 'tmp'\n");
        assert!(
            parse_project_rules(folder_toml.as_bytes(), &config, None).is_err(),
            "folder path {bad:?} must be rejected"
        );
        let nt_toml = format!("version = 1\nnever_touch = [{bad:?}]\n");
        assert!(
            parse_project_rules(nt_toml.as_bytes(), &config, None).is_err(),
            "never_touch path {bad:?} must be rejected"
        );
    }

    let mut oversized = String::from("version = 1\n# ");
    oversized.push_str(&"a".repeat(PROJECT_PLACES_MAX_FILE_BYTES + 16));
    let err = parse_project_rules(oversized.as_bytes(), &config, None)
        .expect_err("files over 64 KiB must be rejected");
    assert!(!err.is_empty());

    // Deeply nested dotted keys (> 80 expanded depth) must be rejected before parse.
    let deep = format!(
        "version = 1\n{} = 1\n",
        (0..90)
            .map(|i| format!("k{i}"))
            .collect::<Vec<_>>()
            .join(".")
    );
    let err = parse_project_rules(deep.as_bytes(), &config, None)
        .expect_err("deeply nested TOML must be rejected");
    assert!(!err.is_empty());

    // Case-folded duplicates on Windows must be rejected.
    #[cfg(windows)]
    {
        let dup = "version = 1\nnever_touch = ['Fixtures', 'fixtures']\n";
        assert!(
            parse_project_rules(dup.as_bytes(), &config, None).is_err(),
            "case-insensitive duplicate never_touch paths must be rejected on Windows"
        );
    }
}

#[test]
fn discovery_uses_nearest_file_and_rejects_links() {
    let config = default_config();
    let dir = tempfile::tempdir().unwrap();
    let outer = dir.path().join("outer");
    let inner = outer.join("inner");
    let target_dir = inner.join("fixtures").join("golden");
    fs::create_dir_all(&target_dir).unwrap();

    write_project_file(&outer, "version = 1\nprofiles = ['outer']\n");
    write_project_file(&inner, "version = 1\nprofiles = ['inner']\n");

    match discover_for_folder(&target_dir, &config, None) {
        ProjectRulesDiscovery::Accepted {
            project_root,
            document,
            ..
        } => {
            assert_eq!(project_root, inner);
            assert_eq!(document.profiles, vec!["inner"]);
        }
        other => panic!("expected inner project rules, got {other:?}"),
    }

    // Linked target inside the project must reject the whole project file.
    let link_project = dir.path().join("link-proj");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&link_project).unwrap();
    fs::create_dir_all(&outside).unwrap();
    write_project_file(&link_project, "version = 1\nnever_touch = ['linked']\n");
    let linked_path = link_project.join("linked");
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &linked_path.to_string_lossy(),
                &outside.to_string_lossy(),
            ])
            .status()
            .expect("mklink /J");
        assert!(status.success());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, &linked_path).expect("symlink");
    }
    match discover_for_folder(&link_project, &config, None) {
        ProjectRulesDiscovery::Rejected { diagnostics, .. } => {
            assert!(!diagnostics.is_empty());
        }
        other => panic!("expected linked target rejection, got {other:?}"),
    }

    // Linked `.quickthorn` directory must also reject cleanly.
    let link_quickthorn_proj = dir.path().join("link-quickthorn-proj");
    let real_quickthorn = dir.path().join("real-quickthorn");
    fs::create_dir_all(&link_quickthorn_proj).unwrap();
    fs::create_dir_all(&real_quickthorn).unwrap();
    fs::write(real_quickthorn.join("managed.toml"), "version = 1\n").unwrap();
    let linked_quickthorn = link_quickthorn_proj.join(".quickthorn");
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &linked_quickthorn.to_string_lossy(),
                &real_quickthorn.to_string_lossy(),
            ])
            .status()
            .expect("mklink /J");
        assert!(status.success());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&real_quickthorn, &linked_quickthorn).expect("symlink");
    }
    match discover_for_folder(&link_quickthorn_proj, &config, None) {
        ProjectRulesDiscovery::Rejected { diagnostics, .. } => {
            assert!(!diagnostics.is_empty());
        }
        other => panic!("expected linked .quickthorn rejection, got {other:?}"),
    }

    // Non-regular directory (or symlink) at `.quickthorn/managed.toml` itself must reject cleanly.
    let dir_as_file_proj = dir.path().join("dir-as-file-proj");
    fs::create_dir_all(dir_as_file_proj.join(".quickthorn").join("managed.toml")).unwrap();
    match discover_for_folder(&dir_as_file_proj, &config, None) {
        ProjectRulesDiscovery::Rejected { diagnostics, .. } => {
            assert!(!diagnostics.is_empty());
        }
        other => panic!("expected non-regular managed.toml rejection, got {other:?}"),
    }
    #[cfg(unix)]
    {
        let sym_file_proj = dir.path().join("sym-file-proj");
        fs::create_dir_all(sym_file_proj.join(".quickthorn")).unwrap();
        let outside_file = dir.path().join("outside-managed.toml");
        fs::write(&outside_file, "version = 1\n").unwrap();
        std::os::unix::fs::symlink(
            &outside_file,
            sym_file_proj.join(".quickthorn").join("managed.toml"),
        )
        .expect("symlink managed.toml");
        match discover_for_folder(&sym_file_proj, &config, None) {
            ProjectRulesDiscovery::Rejected { diagnostics, .. } => {
                assert!(!diagnostics.is_empty());
            }
            other => panic!("expected symlinked managed.toml rejection, got {other:?}"),
        }
    }
}

#[test]
fn project_rules_have_no_effect_outside_configured_roots() {
    let dir = tempfile::tempdir().unwrap();
    let configured_root = dir.path().join("managed-root");
    let outside_project = dir.path().join("outside-project");
    fs::create_dir_all(&configured_root).unwrap();
    fs::create_dir_all(outside_project.join("fixtures").join("golden")).unwrap();
    write_project_file(
        &outside_project,
        "version = 1\nnever_touch = ['fixtures/golden']\n[[folder]]\npath = 'fixtures/golden'\nkind = 'evidence'\n",
    );

    let (_cfg, store) = setup_store_with_root(&configured_root);
    let report = store
        .report(ManagedReportQuery { root: None })
        .expect("report");
    assert_eq!(report.roots.len(), 1);
    assert!(report.roots[0].folders.is_empty());
    let plan = store
        .plan_with_checks(None, None, &EmptyProbe, old_walk, |_, _| Ok(Vec::new()))
        .expect("plan");
    assert!(plan.folders.is_empty());
}

#[test]
fn project_rules_lengthen_retention_and_reject_shorter_retention() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("repo");
    fs::create_dir_all(&project).unwrap();

    // User's default retention: tmp = 1 day, scratch = 7 days, cache = None (infinite).
    // Create an expired 5-day-old `tmp` folder inside the project (which is also the managed root).
    let tmp_folder = project.join("run-5d");
    write_expired_bound_lease(&tmp_folder, "tmp", 5);
    let (_cfg, store) = setup_store_with_root(&project);

    let find_report = |rep: &quickthorn_api::ManagedReport| {
        rep.roots[0]
            .folders
            .iter()
            .find(|f| Path::new(&f.path).file_name().and_then(|n| n.to_str()) == Some("run-5d"))
            .expect("run-5d in report")
            .clone()
    };
    let find_plan = |plan: &quickthorn_api::ManagedPlan| {
        plan.folders
            .iter()
            .find(|f| Path::new(&f.path).file_name().and_then(|n| n.to_str()) == Some("run-5d"))
            .expect("run-5d in plan")
            .clone()
    };

    // Without project rules, 5-day-old `tmp` (keep = 1d) is expired -> ready to quarantine.
    let baseline_plan = store
        .plan_with_checks(None, None, &EmptyProbe, old_walk, |_, _| Ok(Vec::new()))
        .expect("baseline plan");
    assert_eq!(
        find_plan(&baseline_plan).verdict,
        ManagedVerdict::Quarantine
    );

    // 1. Shorter retention (scratch = 3 < 7) rejects the WHOLE file; user's 1d tmp applies.
    write_project_file(
        &project,
        "version = 1\n[retention]\ntmp = 14\nscratch = 3\n",
    );
    let rejected_report = store
        .report(ManagedReportQuery { root: None })
        .expect("rejected report");
    let rejected_folder = find_report(&rejected_report);
    assert!(
        rejected_folder
            .reasons
            .iter()
            .any(|r| r.contains("managed.toml") && r.to_lowercase().contains("reject")),
        "report should explain why .quickthorn/managed.toml was rejected: {:?}",
        rejected_folder.reasons
    );
    let rejected_plan = store
        .plan_with_checks(None, None, &EmptyProbe, old_walk, |_, _| Ok(Vec::new()))
        .expect("rejected plan");
    assert_eq!(
        find_plan(&rejected_plan).verdict,
        ManagedVerdict::Quarantine
    );

    // 2. Finite retention over infinite kind (`cache = 30`) also rejects the whole file.
    write_project_file(&project, "version = 1\n[retention]\ncache = 30\n");
    let infinite_report = store
        .report(ManagedReportQuery { root: None })
        .expect("infinite-kind report");
    let infinite_folder = find_report(&infinite_report);
    assert!(
        infinite_folder
            .reasons
            .iter()
            .any(|r| r.contains("managed.toml") && r.to_lowercase().contains("reject")),
        "report must reject finite retention for cache: {:?}",
        infinite_folder.reasons
    );
    let infinite_plan = store
        .plan_with_checks(None, None, &EmptyProbe, old_walk, |_, _| Ok(Vec::new()))
        .expect("infinite-kind plan");
    assert_eq!(
        find_plan(&infinite_plan).verdict,
        ManagedVerdict::Quarantine
    );

    // 3. Valid longer retention (tmp = 14 > 1) extends retention so 5-day-old folder is kept,
    //    and report names `.quickthorn/managed.toml`.
    write_project_file(&project, "version = 1\n[retention]\ntmp = 14\n");
    let lengthened_report = store
        .report(ManagedReportQuery { root: None })
        .expect("lengthened report");
    let lengthened_folder = find_report(&lengthened_report);
    assert!(
        lengthened_folder
            .reasons
            .iter()
            .any(|r| r.contains("managed.toml") && r.contains("14")),
        "report must name the project file for lengthened retention: {:?}",
        lengthened_folder.reasons
    );
    let lengthened_plan = store
        .plan_with_checks(None, None, &EmptyProbe, old_walk, |_, _| Ok(Vec::new()))
        .expect("lengthened plan");
    assert_eq!(find_plan(&lengthened_plan).verdict, ManagedVerdict::Keep);

    // 4. Retention above `policy.max_retain_days` (default 90) clamps to 90 days.
    write_project_file(&project, "version = 1\n[retention]\ntmp = 365\n");
    let clamped_report = store
        .report(ManagedReportQuery { root: None })
        .expect("clamped report");
    let clamped_folder = find_report(&clamped_report);
    assert!(
        clamped_folder
            .reasons
            .iter()
            .any(|r| r.contains("managed.toml") && r.contains("90 day(s)")),
        "retention above policy.max_retain_days should clamp to 90 days: {:?}",
        clamped_folder.reasons
    );
}

#[test]
fn project_rules_add_never_touch_block_plan_and_report_names_rule_source() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("repo");
    let fixtures_root = project.join("fixtures");
    let golden = fixtures_root.join("golden");
    let scratch = fixtures_root.join("scratch-run");
    write_expired_bound_lease(&golden, "tmp", 5);
    write_expired_bound_lease(&scratch, "tmp", 5);
    write_project_file(
        &project,
        r#"
version = 1
profiles = ["cargo"]
never_touch = ["fixtures/golden"]

[[folder]]
path = "fixtures/unlabeled"
kind = "evidence"
"#,
    );
    fs::create_dir_all(fixtures_root.join("unlabeled")).unwrap();

    let (_cfg, store) = setup_store_with_root(&fixtures_root);
    let report = store
        .report(ManagedReportQuery { root: None })
        .expect("report");
    let by_name = |name: &str| {
        report.roots[0]
            .folders
            .iter()
            .find(|f| Path::new(&f.path).file_name().and_then(|n| n.to_str()) == Some(name))
            .expect("folder in report")
    };

    let golden_rep = by_name("golden");
    assert!(
        golden_rep
            .reasons
            .iter()
            .any(|r| r.contains("managed.toml") && r.contains("fixtures/golden")),
        "report should name .quickthorn/managed.toml for never_touch: {:?}",
        golden_rep.reasons
    );
    assert!(
        golden_rep
            .reasons
            .iter()
            .any(|r| r.contains("managed.toml") && r.contains("cargo")),
        "report should name .quickthorn/managed.toml for profile recommendation: {:?}",
        golden_rep.reasons
    );

    let unlabeled_rep = by_name("unlabeled");
    assert_eq!(unlabeled_rep.kind.as_deref(), Some("evidence"));
    assert!(
        unlabeled_rep
            .reasons
            .iter()
            .any(|r| r.contains("managed.toml") && r.contains("evidence")),
        "report should name .quickthorn/managed.toml for folder kind label: {:?}",
        unlabeled_rep.reasons
    );

    let plan = store
        .plan_with_checks(None, None, &EmptyProbe, old_walk, |_, _| Ok(Vec::new()))
        .expect("plan");
    let plan_by_name = |name: &str| {
        plan.folders
            .iter()
            .find(|f| Path::new(&f.path).file_name().and_then(|n| n.to_str()) == Some(name))
            .expect("folder in plan")
    };

    let golden_plan = plan_by_name("golden");
    assert_eq!(golden_plan.verdict, ManagedVerdict::Keep);
    assert_eq!(
        golden_plan.checks.get(&ManagedCheck::NeverTouch),
        Some(&ManagedCheckStatus::Failed)
    );
    assert!(
        golden_plan
            .reasons
            .iter()
            .any(|r| r.contains("managed.toml") && r.contains("fixtures/golden")),
        "plan must block golden with a project-rule reason: {:?}",
        golden_plan.reasons
    );

    // Sibling folder `scratch-run` is NOT matched by `never_touch = ["fixtures/golden"]`.
    let scratch_plan = plan_by_name("scratch-run");
    assert_eq!(scratch_plan.verdict, ManagedVerdict::Quarantine);
    assert_eq!(
        scratch_plan.checks.get(&ManagedCheck::NeverTouch),
        Some(&ManagedCheckStatus::Passed)
    );
}

#[test]
fn shorter_folder_retain_days_rejects_whole_file_for_all_folders_and_root_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("repo");
    let work_root = project.join("work");
    let alpha = work_root.join("alpha");
    let zebra = work_root.join("zebra");
    // `alpha` is `tmp` (user keep = 1d), `zebra` is `scratch` (user keep = 7d).
    // Note `alpha` sorts BEFORE `zebra`, so scan order tests whole-file rejection.
    write_expired_bound_lease(&alpha, "tmp", 5);
    write_expired_bound_lease(&zebra, "scratch", 10);

    let (_cfg, store) = setup_store_with_root(&work_root);

    // 1. `[[folder]]` WITHOUT `kind` sets `retain_days = 3` on `work/zebra` (< 7d scratch)
    //    while also marking `work/alpha` as `never_touch`. The ENTIRE file must be rejected
    //    so `alpha` does NOT receive `never_touch`.
    write_project_file(
        &project,
        r#"
version = 1
never_touch = ["work/alpha"]

[[folder]]
path = "work/zebra"
retain_days = 3
"#,
    );
    let plan = store
        .plan_with_checks(None, None, &EmptyProbe, old_walk, |_, _| Ok(Vec::new()))
        .expect("plan");
    let alpha_plan = plan
        .folders
        .iter()
        .find(|f| Path::new(&f.path).file_name().and_then(|n| n.to_str()) == Some("alpha"))
        .expect("alpha");
    assert_eq!(
        alpha_plan.verdict,
        ManagedVerdict::Quarantine,
        "alpha must not receive never_touch from a file rejected due to zebra's shorter retain_days"
    );
    assert_eq!(
        alpha_plan.checks.get(&ManagedCheck::NeverTouch),
        Some(&ManagedCheckStatus::Passed)
    );

    // 2. `[[folder]]` WITH `kind = "tmp"` and `retain_days = 5` (valid for `tmp`,
    //    shorter than `zebra`'s actual on-disk `scratch` lease = 7d) must also reject
    //    the entire file for both `alpha` and `zebra`.
    write_project_file(
        &project,
        r#"
version = 1
never_touch = ["work/alpha"]

[[folder]]
path = "work/zebra"
kind = "tmp"
retain_days = 5
"#,
    );
    let plan2 = store
        .plan_with_checks(None, None, &EmptyProbe, old_walk, |_, _| Ok(Vec::new()))
        .expect("plan2");
    let alpha_plan2 = plan2
        .folders
        .iter()
        .find(|f| Path::new(&f.path).file_name().and_then(|n| n.to_str()) == Some("alpha"))
        .expect("alpha");
    assert_eq!(alpha_plan2.verdict, ManagedVerdict::Quarantine);

    // 3. Root-level `retain_days = 10` longer than global `tmp = 1`: a project file
    //    requesting `retain_days = 5` on `work/alpha` must be rejected as shorter than
    //    the root's 10-day retention, leaving `alpha` unprotected by `never_touch`.
    let cfg_override = tempfile::tempdir().unwrap();
    let root_str = work_root.to_string_lossy().replace('\\', "\\\\");
    fs::write(
        cfg_override.path().join(PORTABLE),
        "version = 1\n[[root]]\nid = \"work\"\nmode = \"allocate\"\nkind = \"tmp\"\nretain_days = 10\n",
    )
    .unwrap();
    fs::write(
        cfg_override.path().join(LOCAL),
        format!("version = 1\n[paths]\nwork = \"{root_str}\"\n"),
    )
    .unwrap();
    let store_override = ManagedStore::at(cfg_override.path().to_path_buf());
    write_project_file(
        &project,
        r#"
version = 1
never_touch = ["work/alpha"]

[[folder]]
path = "work/alpha"
retain_days = 5
"#,
    );
    let rep_override = store_override
        .report(ManagedReportQuery { root: None })
        .expect("report with root retain_days");
    let alpha_rep = rep_override.roots[0]
        .folders
        .iter()
        .find(|f| Path::new(&f.path).file_name().and_then(|n| n.to_str()) == Some("alpha"))
        .expect("alpha in report");
    assert!(
        alpha_rep
            .reasons
            .iter()
            .any(|r| r.contains("managed.toml") && r.to_lowercase().contains("reject")),
        "project file requesting 5 days must be rejected under root retain_days = 10: {:?}",
        alpha_rep.reasons
    );
    assert!(
        !alpha_rep
            .reasons
            .iter()
            .any(|r| r.contains("Protected by project never_touch")),
        "rejected file must not contribute never_touch: {:?}",
        alpha_rep.reasons
    );
}
