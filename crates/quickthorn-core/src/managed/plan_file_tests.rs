use std::fs;
use std::path::Path;
use std::process::Command;

use chrono::{DateTime, TimeDelta};
use quickthorn_api::{ManagedConfigEdit, ManagedRootMode};
use quickthorn_platform::cleanup_walk::CleanupWalk;
use quickthorn_platform::process_probe::{ProcessFact, ProcessProbeError, ProcessSnapshot};
use quickthorn_testkit::process_probe::FakeProcessProbe;
use serde_json::{json, Value};

use super::config::{LOCAL, PORTABLE};
use super::plan::{CheckName, CheckStatus, ProbeFacts, Verdict};
use super::plan_file::canonicalize;
use super::{now, settings, CleanupPlan, ManagedStore, NeverTouchEdit};

fn expired_candidate(
    root: &Path,
    folder: &Path,
) -> Result<ManagedStore, Box<dyn std::error::Error>> {
    fs::create_dir_all(folder)?;
    fs::write(
        folder.join(".quickthorn-lease.json"),
        serde_json::to_vec(&json!({
            "schema": "quickthorn.lease/v1",
            "kind": "tmp",
            "producer": "plan-file-test",
            "created": (now() - TimeDelta::days(7)).to_rfc3339(),
            "path": canonicalize(folder)?,
        }))?,
    )?;
    let store = ManagedStore::at(root.with_file_name("config"));
    store.edit_config(
        ManagedConfigEdit::AddRoot {
            id: "fixture".into(),
            mode: ManagedRootMode::Observe,
            path: Some(root.display().to_string()),
        },
        false,
    )?;
    Ok(store)
}

fn fixture_git(directory: &Path, args: &[&str]) -> std::io::Result<()> {
    let result = Command::new("git")
        .current_dir(directory)
        .args([
            "-c",
            "user.name=Quickthorn test",
            "-c",
            "user.email=quickthorn@example.test",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=.git/disabled-hooks",
        ])
        .args(args)
        .output()?;
    assert!(result.status.success(), "{args:?} {result:?}");
    Ok(())
}

fn assert_git_database_kept(store: &ManagedStore) -> Result<(), super::ManagedError> {
    let plan = store.plan(None, None)?;
    assert_eq!(plan.folders.len(), 1);
    let folder = &plan.folders[0];
    assert_eq!(
        folder.checks[&CheckName::Git],
        CheckStatus::Failed,
        "{:?}",
        folder.reasons
    );
    assert_eq!(folder.verdict, Verdict::Keep);
    assert!(folder.reasons.iter().any(|reason| {
        reason == "A Git repository without a working tree is inside this folder."
    }));
    Ok(())
}

#[test]
fn plan_keeps_a_candidate_named_dot_git() {
    let fixture = tempfile::tempdir().unwrap();
    let root = canonicalize(fixture.path()).unwrap().join("managed");
    fs::create_dir(&root).unwrap();
    fixture_git(&root, &["init"]).unwrap();
    fixture_git(&root, &["commit", "--allow-empty", "-m", "Unpushed work"]).unwrap();
    let store = expired_candidate(&root, &root.join(".git")).unwrap();
    assert_git_database_kept(&store).unwrap();
}

#[test]
fn plan_keeps_a_bare_repository_at_the_candidate_root() {
    let fixture = tempfile::tempdir().unwrap();
    let root = canonicalize(fixture.path()).unwrap().join("managed");
    let folder = root.join("backup.git");
    fs::create_dir_all(&folder).unwrap();
    fixture_git(&folder, &["init", "--bare"]).unwrap();
    let store = expired_candidate(&root, &folder).unwrap();
    assert_git_database_kept(&store).unwrap();
}

#[test]
fn plan_keeps_a_bare_repository_nested_in_a_candidate() {
    let fixture = tempfile::tempdir().unwrap();
    let root = canonicalize(fixture.path()).unwrap().join("managed");
    let folder = root.join("candidate");
    let bare = folder.join("nested").join("mirror");
    fs::create_dir_all(&bare).unwrap();
    fixture_git(&bare, &["init", "--bare"]).unwrap();
    let store = expired_candidate(&root, &folder).unwrap();
    assert_git_database_kept(&store).unwrap();
}

#[test]
fn plan_checks_a_working_tree_inside_a_candidate() {
    let fixture = tempfile::tempdir().unwrap();
    let root = canonicalize(fixture.path()).unwrap().join("managed");
    let folder = root.join("candidate");
    fs::create_dir_all(&folder).unwrap();
    fixture_git(&folder, &["init"]).unwrap();
    fs::write(
        folder.join(".git/info/exclude"),
        b".quickthorn-lease.json\n",
    )
    .unwrap();
    let store = expired_candidate(&root, &folder).unwrap();
    let plan = store.plan(None, None).unwrap();
    let folder = &plan.folders[0];
    assert_eq!(
        folder.checks[&CheckName::Git],
        CheckStatus::Passed,
        "{:?}",
        folder.reasons
    );
}

#[test]
fn plan_checks_folders_beyond_the_report_entry_budget() {
    let fixture = tempfile::tempdir().unwrap();
    let root = canonicalize(fixture.path()).unwrap().join("managed");
    let folder = root.join("candidate");
    let store = expired_candidate(&root, &folder).unwrap();
    // The lease uses one walk entry, so this exact fixture exceeds the old limit by one.
    for entry in 0..10_000 {
        fs::File::create(folder.join(entry.to_string())).unwrap();
    }
    let plan = store.plan(None, None).unwrap();
    let folder = &plan.folders[0];
    assert_eq!(
        folder.checks[&CheckName::Confinement],
        CheckStatus::Passed,
        "{:?}",
        folder.reasons
    );
    assert!(folder.bytes.is_some());
}

#[test]
fn plan_explains_each_probe_failure_and_keeps_the_folder() {
    let fixture = tempfile::tempdir().unwrap();
    let root = canonicalize(fixture.path()).unwrap().join("managed");
    let folder = root.join("expired");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join(".quickthorn-lease.json"),
        serde_json::to_vec(&json!({
            "schema": "quickthorn.lease/v1",
            "kind": "tmp",
            "producer": "plan-file-test",
            "created": (now() - TimeDelta::days(7)).to_rfc3339(),
            "path": canonicalize(&folder).unwrap(),
        }))
        .unwrap(),
    )
    .unwrap();
    let store = ManagedStore::at(fixture.path().join("config"));
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "fixture".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();

    for (check, reason, process_error) in [
        (
            CheckName::Confinement,
            "Access was denied inside the folder.",
            None,
        ),
        (CheckName::Git, "Git is not installed.", None),
        (
            CheckName::InUse,
            "The running-process check is unavailable on this system.",
            Some(ProcessProbeError::Unsupported),
        ),
        (
            CheckName::InUse,
            "Could not list running processes",
            Some(ProcessProbeError::Enumeration(
                std::io::ErrorKind::PermissionDenied,
            )),
        ),
    ] {
        let process = FakeProcessProbe::new(
            process_error.map_or_else(|| Ok(ProcessSnapshot::default()), Err),
        );
        let plan = store
            .plan_with_checks(
                None,
                None,
                &process,
                |_| {
                    if check == CheckName::Confinement {
                        Err(reason.into())
                    } else {
                        Ok(CleanupWalk {
                            newest_modified: Some((now() - TimeDelta::hours(1)).into()),
                            ..Default::default()
                        })
                    }
                },
                |_, _| {
                    if check == CheckName::Git {
                        Err(reason.into())
                    } else {
                        Ok(Vec::new())
                    }
                },
            )
            .unwrap();
        let folder = &plan.folders[0];
        assert_eq!(folder.verdict, Verdict::Keep);
        assert_eq!(folder.checks[&check], CheckStatus::CouldNotRun);
        assert!(
            folder
                .reasons
                .iter()
                .any(|message| message.contains(reason)),
            "{:?}",
            folder.reasons
        );
        for safe in [CheckName::Confinement, CheckName::Git, CheckName::InUse]
            .into_iter()
            .filter(|safe| *safe != check)
        {
            assert_eq!(folder.checks[&safe], CheckStatus::Passed);
        }
    }
}

#[test]
fn plan_requests_one_snapshot_for_two_eligible_folders_and_none_without_candidates() {
    let fixture = tempfile::tempdir().unwrap();
    let root = canonicalize(fixture.path()).unwrap().join("managed");
    fs::create_dir(&root).unwrap();
    let store = ManagedStore::at(fixture.path().join("config"));
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "fixture".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();
    let probe = FakeProcessProbe::new(Ok(ProcessSnapshot {
        processes: vec![ProcessFact {
            pid: 123,
            started: Some(now().into()),
            executable: None,
            cwd: Some(root.join("first")),
        }],
        uninspected: 1,
    }));
    store.plan_with_process_probe(None, None, &probe).unwrap();
    assert_eq!(probe.calls(), 0);

    for name in ["first", "second"] {
        let folder = root.join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(
            folder.join(".quickthorn-lease.json"),
            serde_json::to_vec(&json!({
                "schema": "quickthorn.lease/v1",
                "kind": "tmp",
                "producer": "plan-file-test",
                "created": (now() - TimeDelta::days(7)).to_rfc3339(),
                "path": canonicalize(&folder).unwrap(),
            }))
            .unwrap(),
        )
        .unwrap();
    }

    let plan = store.plan_with_process_probe(None, None, &probe).unwrap();
    assert_eq!(probe.calls(), 1);
    assert_eq!(plan.folders.len(), 2);
    for folder in plan.folders {
        let expected = if Path::new(&folder.path).ends_with("first") {
            CheckStatus::Failed
        } else {
            CheckStatus::BestEffort
        };
        assert_eq!(folder.checks[&CheckName::InUse], expected);
    }
}

#[test]
fn saved_plan_round_trips_records_revisions_and_changes_only_the_output() {
    let fixture = tempfile::tempdir().unwrap();
    let config_dir = fixture.path().join("config");
    let root = fixture.path().join("managed");
    let expired = root.join("expired");
    fs::create_dir_all(&expired).unwrap();
    fs::create_dir(root.join("unleased")).unwrap();
    fs::write(expired.join("data.txt"), b"keep these bytes").unwrap();
    fs::write(
        expired.join(".quickthorn-lease.json"),
        serde_json::to_vec(&json!({
            "schema": "quickthorn.lease/v1",
            "kind": "tmp",
            "producer": "plan-file-test",
            "created": (now() - TimeDelta::days(7)).to_rfc3339(),
            "path": canonicalize(&expired).unwrap(),
        }))
        .unwrap(),
    )
    .unwrap();
    let store = ManagedStore::at(&config_dir);
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "fixture".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();
    store
        .edit_never_touch(
            NeverTouchEdit::Add {
                pattern: "EXPIRED".into(),
                local: true,
            },
            false,
        )
        .unwrap();

    let before = tree_digest(fixture.path());
    let plan = store.plan(Some("fixture"), None).unwrap();
    assert_eq!(tree_digest(fixture.path()), before);
    let output = fixture.path().join("plan.json");
    let saved = store
        .plan_with_probes(Some("fixture"), Some(&output), |_, _, _, _| ProbeFacts {
            walk: Err("The fixture walk is unavailable.".into()),
            processes: Err("The fixture process list is unavailable.".into()),
            git: Err("The fixture Git check is unavailable.".into()),
        })
        .unwrap();
    let data = fs::read(&output).unwrap();
    fs::remove_file(output).unwrap();
    assert_eq!(tree_digest(fixture.path()), before);
    let decoded: CleanupPlan = serde_json::from_slice(&data).unwrap();
    assert_eq!(decoded, saved);
    assert_eq!(decoded.config_revision, plan.config_revision);
    let portable = fs::read(config_dir.join(PORTABLE)).unwrap();
    let local = fs::read(config_dir.join(LOCAL)).unwrap();
    let prefix = (portable.len() as u64).to_le_bytes();
    let revision_input = [&prefix[..], portable.as_slice(), local.as_slice()].concat();
    assert_eq!(
        decoded.config_revision,
        blake3::hash(&revision_input).to_hex().to_string()
    );
    let created = DateTime::parse_from_rfc3339(&decoded.created).unwrap();
    let expires = DateTime::parse_from_rfc3339(&decoded.expires).unwrap();
    assert_eq!(expires - created, TimeDelta::hours(1));

    let schema: Value = serde_json::from_str(include_str!(
        "../../../../docs/schemas/quickthorn-plan-v1.schema.json"
    ))
    .unwrap();
    let json: Value = serde_json::from_slice(&data).unwrap();
    assert_fields(&schema, &json);
    assert_eq!(json["schema"], schema["properties"]["schema"]["const"]);
    assert_eq!(decoded.folders.len(), fs::read_dir(&root).unwrap().count());
    for (folder, wire) in decoded
        .folders
        .iter()
        .zip(json["folders"].as_array().unwrap())
    {
        assert_fields(&schema["$defs"]["folder"], wire);
        assert_fields(&schema["$defs"]["identity"], &wire["identity"]);
        assert_fields(&schema["$defs"]["checks"], &wire["checks"]);
        assert!(folder.identity.is_some(), "{}", folder.path);
        assert!(!folder.reasons.is_empty(), "{}", folder.path);
        assert_eq!(folder.root, "fixture");
        assert!(folder.bytes.is_none());
        assert!(folder.bytes_reason.is_some());
    }
    let expired = decoded
        .folders
        .iter()
        .find(|f| f.kind.as_deref() == Some("tmp"))
        .unwrap();
    assert_eq!(expired.verdict, Verdict::Keep);
    assert_eq!(expired.checks[&CheckName::InUse], CheckStatus::CouldNotRun);
    assert_eq!(expired.checks[&CheckName::NeverTouch], CheckStatus::Failed);
    let unleased = decoded.folders.iter().find(|f| f.kind.is_none()).unwrap();
    assert_eq!(unleased.verdict, Verdict::ReportOnly);

    let mut revision = decoded.config_revision;
    for name in [PORTABLE, LOCAL] {
        let file = config_dir.join(name);
        let body = fs::read_to_string(&file).unwrap();
        fs::write(&file, format!("{body}\n# changed {name}\n")).unwrap();
        let current = store.plan(None, None).unwrap().config_revision;
        assert_ne!(current, revision, "{name}");
        revision = current;
    }
}

#[allow(clippy::unwrap_used)]
fn assert_fields(shape: &Value, instance: &Value) {
    for required in shape["required"].as_array().unwrap() {
        assert!(
            instance.get(required.as_str().unwrap()).is_some(),
            "{required}"
        );
    }
    for field in instance.as_object().unwrap().keys() {
        assert!(shape["properties"].get(field).is_some(), "{field}");
    }
}

#[allow(clippy::unwrap_used)]
fn tree_digest(root: &Path) -> blake3::Hash {
    fn hash_tree(root: &Path, path: &Path, hash: &mut blake3::Hasher) {
        let mut entries: Vec<_> = fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            let name = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .as_bytes();
            hash.update(&(name.len() as u64).to_le_bytes());
            hash.update(name);
            if path.is_dir() {
                hash.update(b"d");
                hash_tree(root, &path, hash);
            } else {
                hash.update(b"f");
                hash.update(blake3::hash(&fs::read(path).unwrap()).as_bytes());
            }
        }
    }
    let mut hash = blake3::Hasher::new();
    hash_tree(root, root, &mut hash);
    hash.finalize()
}

#[test]
fn never_touch_loads_from_both_scopes_and_dry_run_leaves_both_files_alone() {
    let dir = tempfile::tempdir().unwrap();
    let portable = "version = 1\n[policy]\nnever_touch = ['shared*', 'BOTH']\n";
    let local = "version = 1\n[policy]\nnever_touch = ['machine?', 'both']\n";
    fs::write(dir.path().join(PORTABLE), portable).unwrap();
    fs::write(dir.path().join(LOCAL), local).unwrap();
    let store = ManagedStore::at(dir.path());
    assert_eq!(
        store.config().unwrap().effective.never_touch,
        ["shared*", "BOTH", "machine?"]
    );
    assert!(settings()
        .iter()
        .any(|setting| setting.id == "policy.never_touch"));

    let before = tree_digest(dir.path());
    let add = store
        .edit_never_touch(
            NeverTouchEdit::Add {
                pattern: "new*".into(),
                local: true,
            },
            true,
        )
        .unwrap();
    assert!(add.dry_run);
    assert_eq!(add.files[0].file, LOCAL);
    assert_eq!(
        add.files[0].after["policy"]["never_touch"],
        json!(["machine?", "both", "new*"])
    );
    let remove = store
        .edit_never_touch(
            NeverTouchEdit::Remove {
                pattern: "SHARED*".into(),
                local: false,
            },
            true,
        )
        .unwrap();
    assert!(remove.dry_run);
    assert_eq!(remove.files[0].file, PORTABLE);
    assert_eq!(
        remove.files[0].after["policy"]["never_touch"],
        json!(["BOTH"])
    );
    assert_eq!(tree_digest(dir.path()), before);
}

#[test]
fn invalid_never_touch_patterns_point_to_their_file_and_say_how_to_fix_them() {
    let dir = tempfile::tempdir().unwrap();
    let store = ManagedStore::at(dir.path());
    for name in [PORTABLE, LOCAL] {
        let path = dir.path().join(name);
        for pattern in ["", "  ", "path/sub", r"path\sub"] {
            fs::write(
                &path,
                format!("version = 1\n[policy]\nnever_touch = ['{pattern}']\n"),
            )
            .unwrap();
            let error = store.config().unwrap_err().to_string();
            assert!(
                error.contains(name) && error.contains("policy.never_touch"),
                "{error}"
            );
            assert!(
                error.contains("Fix:") && error.contains("folder name"),
                "{error}"
            );
        }
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn a_plan_is_never_saved_inside_a_managed_folder() {
    let fixture = tempfile::tempdir().unwrap();
    let config_dir = fixture.path().join("config");
    let root = fixture.path().join("managed");
    let folder = root.join("work");
    fs::create_dir_all(&folder).unwrap();
    let store = ManagedStore::at(&config_dir);
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "fixture".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();

    let before = tree_digest(&root);
    for output in [
        folder.join("plan.json"),
        folder.join("nested").join("plan.json"),
    ] {
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let before = tree_digest(&root);
        let error = store.plan(None, Some(&output)).unwrap_err().to_string();
        assert!(error.contains("outside managed folders"), "{error}");
        assert!(!output.exists());
        assert_eq!(tree_digest(&root), before);
    }
    fs::remove_dir(folder.join("nested")).unwrap();
    assert_eq!(tree_digest(&root), before);

    for output in [root.join("plan.json"), fixture.path().join("plan.json")] {
        store.plan(None, Some(&output)).unwrap();
        assert!(output.is_file(), "{}", output.display());
        fs::remove_file(output).unwrap();
    }
}
