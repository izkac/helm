// Some helpers serve only the tests that macOS leaves out.
#![cfg_attr(target_os = "macos", allow(dead_code, unused_imports))]
use super::*;
use quickthorn_platform::scheduler::ProtectionTask;
use std::cell::Cell;

// Cargo output is never cleaned up on macOS: its lock cannot be checked there.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn preview_never_authorizes_unseen_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ManagedStore::at(tmp.path().join("config"));
    let root = tmp.path().join("projects");
    let first = quickthorn_testkit::storage::cargo_session(&root.join("a"), 1, false).unwrap();
    let second = quickthorn_testkit::storage::cargo_session(&root.join("b"), 1, false).unwrap();
    store
        .protect(&StorageRequest {
            action: StorageAction::Configure,
            watch: vec![root],
            manual: true,
            yes: true,
            keep_free: "1M".into(),
            ..Default::default()
        })
        .unwrap();
    let mut request = StorageRequest {
        action: StorageAction::Clean,
        limit: 1,
        ..Default::default()
    };
    let preview = store.protect(&request).unwrap();
    assert_eq!(preview.estimated, 16, "{preview:?}");
    assert!(preview.items[0].eligible);
    request.plan = preview.plan;
    request.yes = true;
    assert_eq!(store.protect(&request).unwrap().removed, 4);
    assert_ne!(first.exists(), second.exists());
}

#[test]
fn completion_evidence_is_tied_to_the_exact_owner_and_folder() {
    use super::super::lease::{Lease, FILE_NAME};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("session");
    fs::create_dir(&path).unwrap();
    let start = std::time::SystemTime::now();
    let mut lease = Lease::for_session(
        path.display().to_string(),
        "tmp".into(),
        None,
        "s1".into(),
        "exec",
        now(),
        Some((123, start)),
    )
    .unwrap();
    let file = path.join(FILE_NAME);
    fs::write(&file, lease.encode().unwrap()).unwrap();
    let original = session_key(&path).unwrap();
    assert_eq!(session_key(&path).as_ref(), Some(&original));
    let reused = Lease::for_session(
        path.display().to_string(),
        "tmp".into(),
        None,
        "s1".into(),
        "exec",
        lease.created,
        Some((123, start + std::time::Duration::from_secs(5))),
    )
    .unwrap();
    fs::write(&file, reused.encode().unwrap()).unwrap();
    assert_ne!(session_key(&path).as_ref(), Some(&original));
    lease
        .record_supervision_lost("unobserved children".into(), Some(0))
        .unwrap();
    fs::write(&file, lease.encode().unwrap()).unwrap();
    assert!(session_key(&path).is_none());
}

#[cfg(windows)]
#[test]
fn confirmed_completion_recovers_in_place_before_cold_build_output() {
    use super::super::lease::{Lease, FILE_NAME};
    use std::time::{Duration, SystemTime};
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("config");
    let store = ManagedStore::at(dir.clone());
    let root = temp.path().join("projects");
    let sessions = root.join("sessions");
    let path = sessions.join("temporary");
    fs::create_dir_all(&path).unwrap();
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("managed.toml"),
        "version=1\n[[root]]\nid='run'\nmode='allocate'\nkind='tmp'\nretain_days=1\n",
    )
    .unwrap();
    fs::write(
        dir.join("managed.local.toml"),
        format!("version=1\n[paths]\nrun='{}'\n", sessions.display()),
    )
    .unwrap();
    store
        .protect(&StorageRequest {
            action: StorageAction::Configure,
            watch: vec![root.clone()],
            manual: true,
            yes: true,
            keep_free: "1M".into(),
            ..Default::default()
        })
        .unwrap();
    let old = SystemTime::now() - Duration::from_secs(3 * 86400);
    let lease = Lease::for_session(
        path.display().to_string(),
        "tmp".into(),
        None,
        "s1".into(),
        "exec",
        old.into(),
        Some((123, old)),
    )
    .unwrap();
    let lease_file = path.join(FILE_NAME);
    let original = lease.encode().unwrap();
    fs::write(&lease_file, &original).unwrap();
    let tmp = path.join("data.tmp");
    fs::write(&tmp, "temp").unwrap();
    fs::File::options()
        .write(true)
        .open(&tmp)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let build = quickthorn_testkit::storage::cargo_session(&root.join("a"), 1, false).unwrap();
    fs::create_dir(root.join("sccache")).unwrap();
    let preview = || {
        store
            .protect(&StorageRequest {
                action: StorageAction::Clean,
                dry_run: true,
                ..Default::default()
            })
            .unwrap()
    };
    assert_eq!(preview().estimated, 16);
    let key = session_key(&path).unwrap();
    assert!(record_completion(&dir, &key, 0));
    assert_eq!(
        preview().estimated,
        16,
        "keep period applies after completion"
    );
    save(
        &dir,
        &key,
        &Completion {
            ended: now().timestamp() - 2 * 86400,
            exit_code: 0,
        },
    )
    .unwrap();
    for _ in 0..2 {
        let plan = preview();
        assert_eq!(plan.estimated, 20, "{plan:?}");
        assert_eq!(plan.items[0].path, path);
        assert_eq!(plan.items[1].path, build);
        assert!(plan
            .items
            .iter()
            .any(|i| i.kind == "sccache" && !i.eligible));
    }
    assert_eq!(fs::read(&lease_file).unwrap(), original);
}

#[derive(Default)]
struct Schedule {
    active: Cell<bool>,
    fail: Cell<bool>,
    refuse_removal: Cell<bool>,
}
impl ProtectionTask for Schedule {
    fn verified(&self) -> Result<bool> {
        Ok(self.active.get())
    }
    fn install_verified(&self) -> Result<()> {
        self.active.set(true);
        if self.fail.get() {
            return Err("verification failed".into());
        }
        Ok(())
    }
    fn remove_owned(&self) -> Result<()> {
        if self.refuse_removal.get() {
            return Err("scheduler offline".into());
        }
        self.active.set(false);
        Ok(())
    }
}

// Cargo output is never cleaned up on macOS: its lock cannot be checked there.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn failed_enable_rolls_back_and_missing_task_suspends_cleanup() {
    use StorageAction::*;
    let tmp = tempfile::tempdir().unwrap();
    let store = ManagedStore::at(tmp.path().join("config"));
    let root = tmp.path().join("projects");
    fs::create_dir(&root).unwrap();
    let schedule = Schedule::default();
    let ask = |action| {
        let mut req = StorageRequest {
            action,
            automatic: true,
            cleanup_tools: Some(vec!["cargo".into()]),
            watch: vec![root.clone()],
            keep_free: "999999G".into(),
            dry_run: true,
            ..Default::default()
        };
        if matches!(action, Configure | Repair | Disable) {
            req.plan = store.protect_with(&req, &schedule, &BTreeMap::new())?.plan;
        }
        req.dry_run = false;
        req.yes = true;
        store.protect_with(&req, &schedule, &BTreeMap::new())
    };
    schedule.fail.set(true);
    assert!(ask(Configure).is_err());
    assert!(!ask(Status).unwrap().enabled);
    assert!(!schedule.active.get());
    schedule.fail.set(false);
    assert!(ask(Configure).unwrap().scheduled);
    schedule.active.set(false);
    assert_eq!(ask(Status).unwrap().health, "Schedule needs repair");
    let path = quickthorn_testkit::storage::cargo_session(&root, 260, false).unwrap();
    assert_eq!(ask(Check).unwrap().removed, 0);
    assert!(path.exists());
    assert!(ask(Repair).unwrap().scheduled);
    let lock = reclaim::lock(&store.dir).unwrap();
    assert!(ask(Check).unwrap().in_progress);
    assert!(path.exists());
    drop(lock);
    let result = ask(Check).unwrap();
    assert_eq!(result.removed, 263, "{result:?}");
    assert!(result.drives[0].shortfall > 0);
    assert!(!path.exists());
    schedule.refuse_removal.set(true);
    assert!(ask(Disable).is_err());
    let off = ask(Status).unwrap();
    assert!(!off.enabled && !off.automatic);
    assert_eq!(off.health, "Old schedule remains");
    schedule.refuse_removal.set(false);
    assert!(!ask(Disable).unwrap().enabled);
    assert!(!schedule.active.get());
}

/// A watched folder was deleted and created again, and Quickthorn then moved:
/// repair refused until the folder was confirmed, and confirming refused until the repair.
// Cargo output is never cleaned up on macOS: its lock cannot be checked there.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn storage_regression_repair_works_with_a_recreated_folder() {
    use StorageAction::*;
    let tmp = tempfile::tempdir().unwrap();
    let store = ManagedStore::at(tmp.path().join("config"));
    let root = tmp.path().join("projects");
    fs::create_dir(&root).unwrap();
    let schedule = Schedule::default();
    let ask = |action| {
        let mut req = StorageRequest {
            action,
            automatic: true,
            cleanup_tools: Some(vec!["cargo".into()]),
            watch: vec![root.clone()],
            keep_free: "999999G".into(),
            dry_run: true,
            ..Default::default()
        };
        if matches!(action, Configure | Repair) {
            req.plan = store.protect_with(&req, &schedule, &BTreeMap::new())?.plan;
        }
        req.dry_run = false;
        req.yes = true;
        store.protect_with(&req, &schedule, &BTreeMap::new())
    };
    ask(Configure).unwrap();
    // The old folder stays, so the new one cannot get the same identity.
    fs::rename(&root, tmp.path().join("old-projects")).unwrap();
    fs::create_dir(&root).unwrap();
    let mut p = policy(&store.dir).unwrap();
    p.worker = Some("previous-checker".into());
    save(&store.dir, SETTINGS, &p).unwrap();
    schedule.active.set(false);

    assert!(ask(Repair).unwrap().scheduled);
    // Repairing the schedule does not approve the new folder.
    let build = quickthorn_testkit::storage::cargo_session(&root, 260, false).unwrap();
    assert_eq!(ask(Check).unwrap().removed, 0);
    assert!(build.exists());
    assert_eq!(ask(Status).unwrap().health, "Check monitored folders");

    ask(Configure).unwrap();
    assert_eq!(ask(Check).unwrap().removed, 263);
    assert!(!build.exists());
}

#[test]
fn incomplete_scans_are_visible_without_repeating_every_healthy_check() {
    let tmp = tempfile::tempdir().unwrap();
    let store = ManagedStore::at(tmp.path().join("config"));
    let root = tmp.path().join("projects");
    fs::create_dir_all(root.join("a/b/c/d/e/f/g/h/i/j/k/l/m")).unwrap();
    let ask = |action| {
        store
            .protect(&StorageRequest {
                action,
                manual: true,
                watch: vec![root.clone()],
                keep_free: "1M".into(),
                yes: true,
                ..Default::default()
            })
            .unwrap()
    };
    ask(StorageAction::Configure);
    let lock = reclaim::lock(&store.dir).unwrap();
    let concurrent = ask(StorageAction::Check);
    assert!(concurrent.in_progress && concurrent.last_check.is_some());
    assert!(!ask(StorageAction::Status)
        .notes
        .iter()
        .any(|note| note.contains("Last background check failed")));
    drop(lock);
    // The restartable walker now reaches beyond the old depth cap.
    assert_eq!(ask(StorageAction::Check).inventory.state, "complete");
    assert!(!ask(StorageAction::Status)
        .notes
        .iter()
        .any(|note| note.contains("Last background check failed")));
    fs::create_dir(root.join("node_modules")).unwrap();
    assert_eq!(ask(StorageAction::Check).total, 0);
    assert!(ask(StorageAction::Status).last_check.is_some());
    assert_eq!(ask(StorageAction::Scan).total, 1);
    fs::rename(&root, tmp.path().join("old")).unwrap();
    fs::create_dir(&root).unwrap();
    assert!(ask(StorageAction::Scan).incomplete);
    assert!(ask(StorageAction::Status).drives[0].free.is_none());
}

fn monitored(root: &Path) -> ManagedStore {
    let store = ManagedStore::at(root.join("config"));
    let projects = root.join("projects");
    fs::create_dir_all(&projects).unwrap();
    store
        .protect(&StorageRequest {
            action: StorageAction::Configure,
            watch: vec![projects],
            manual: true,
            yes: true,
            keep_free: "1M".into(),
            ..Default::default()
        })
        .unwrap();
    store
}

#[test]
fn storage_regression_startup_during_long_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    let _worker = reclaim::lock(&store.dir).unwrap();
    let r = store
        .protect(&StorageRequest {
            action: StorageAction::Check,
            ..Default::default()
        })
        .unwrap();
    assert!(r.last_check.is_some());
    assert!(!store.dir.join("protection-check-error.json").exists());
}

#[test]
fn storage_regression_partial_inventory_still_samples() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    fs::create_dir_all(tmp.path().join("projects").join("deep/".repeat(14))).unwrap();
    let r = store
        .protect(&StorageRequest {
            action: StorageAction::Check,
            ..Default::default()
        })
        .unwrap();
    assert!(
        r.last_check.is_some(),
        "a partial walk lost a successful reading"
    );
}

fn status_json(store: &ManagedStore) -> serde_json::Value {
    serde_json::to_value(store.protect(&StorageRequest::default()).unwrap()).unwrap()
}
fn run_check(store: &ManagedStore) -> StorageReport {
    store
        .protect(&StorageRequest {
            action: StorageAction::Check,
            ..Default::default()
        })
        .unwrap()
}
#[test]
fn storage_contract() {
    let r: StorageRequest = serde_json::from_value(
        serde_json::json!({"excludedTools":["npm"],"protectFolders":[],"routes":["cargo"]}),
    )
    .unwrap();
    let json = serde_json::to_value(r).unwrap();
    assert_eq!(json["excludedTools"][0], "npm");
    let mut old = serde_json::to_value(StorageReport::default()).unwrap();
    old.as_object_mut().unwrap().remove("tools");
    assert!(serde_json::from_value::<StorageReport>(old).is_ok());
}
#[test]
fn storage_migration() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    let f = store.dir.join(SETTINGS);
    let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&f).unwrap()).unwrap();
    legacy["version"] = 1.into();
    legacy.as_object_mut().unwrap().remove("preferences");
    save(&store.dir, SETTINGS, &legacy).unwrap();
    let before = fs::read(&f).unwrap();
    let result = status_json(&store);
    assert_eq!(result["preferences"]["routes"], serde_json::json!([]));
    assert_eq!(fs::read(&f).unwrap(), before);
    assert!(!result["automatic"].as_bool().unwrap());
    assert_eq!(result["drives"][0]["reserve"], 1048576);
    legacy["version"] = 99.into();
    save(&store.dir, SETTINGS, &legacy).unwrap();
    assert!(store.protect(&StorageRequest::default()).is_err());
}
#[test]
fn storage_slice() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    let root = tmp.path().join("projects");
    for i in 0..250 {
        fs::write(root.join(format!("file{i}")), b"").unwrap();
    }
    let r = run_check(&store);
    assert!(r.incomplete);
    let mut status = status_json(&store);
    assert_eq!(status["inventory"]["state"], "scanning");
    for _ in 0..20 {
        let next = ManagedStore::at(store.dir.clone());
        run_check(&next);
        status = status_json(&next);
        if status["inventory"]["state"] == "complete" {
            break;
        }
    }
    assert_eq!(status["inventory"]["state"], "complete");
    assert!(status["inventory"]["visited"].as_u64().unwrap() >= 250);
}
#[test]
fn storage_rebuild() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    fs::write(store.dir.join("inventory.json"), b"{").unwrap();
    run_check(&store);
    assert_eq!(status_json(&store)["inventory"]["state"], "complete");
    assert!(read::<serde_json::Value>(&store.dir, "inventory.json").is_ok());
}
#[test]
fn storage_pressure() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    run_check(&store);
    let r = status_json(&store);
    assert!(r["drives"][0]["sampledAt"].is_number());
    fs::rename(tmp.path().join("projects"), tmp.path().join("gone")).unwrap();
    run_check(&store);
    let off = status_json(&store);
    assert_eq!(off["drives"][0]["sampledAt"], r["drives"][0]["sampledAt"]);
    assert!(off["drives"][0]["free"].is_null());
}

fn edit_request(tmp: &Path, fields: serde_json::Value) -> StorageRequest {
    let mut r = serde_json::json!({"action":"configure","watch":[tmp.join("projects")],"keepFree":"1M","manual":true,"dryRun":true});
    r.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    serde_json::from_value(r).unwrap()
}
fn confirm(store: &ManagedStore, mut req: StorageRequest) -> StorageReport {
    req.plan = store.protect(&req).unwrap().plan;
    req.yes = true;
    req.dry_run = false;
    store.protect(&req).unwrap()
}
fn install_jest(tmp: &Path) {
    let pkg = tmp.join("projects/node_modules/jest");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("package.json"),
        r#"{"name":"jest","version":"30.0.0"}"#,
    )
    .unwrap();
}
#[test]
fn storage_detection() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    install_jest(tmp.path());
    let json = status_json(&store);
    let list = json["tools"].as_array().unwrap();
    assert_eq!(
        list.iter()
            .filter(|t| t["id"] == "jest" && t["installed"] == true && t["selected"] == true)
            .count(),
        1
    );
    assert!(!tmp
        .path()
        .join("projects/node_modules/jest/index.js")
        .exists());
}
#[test]
fn storage_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    confirm(
        &store,
        edit_request(tmp.path(), serde_json::json!({"excludedTools":["jest"]})),
    );
    install_jest(tmp.path());
    let json = status_json(&ManagedStore::at(store.dir.clone()));
    assert!(json["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == "jest" && t["selected"] == false));
}
// Cargo output is never cleaned up on macOS: its lock cannot be checked there.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn storage_excluded() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    let session =
        quickthorn_testkit::storage::cargo_session(&tmp.path().join("projects/a"), 1, false)
            .unwrap();
    let mut clean = StorageRequest {
        action: StorageAction::Clean,
        ..Default::default()
    };
    let preview = store.protect(&clean).unwrap();
    assert_eq!(preview.estimated, 16);
    clean.plan = preview.plan;
    clean.yes = true;
    confirm(
        &store,
        edit_request(tmp.path(), serde_json::json!({"excludedTools":["cargo"]})),
    );
    assert!(store.protect(&clean).is_err());
    clean.yes = false;
    assert_eq!(store.protect(&clean).unwrap().estimated, 0);
    assert!(session.exists());
}
#[test]
fn storage_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    let other = tmp.path().join("other");
    fs::create_dir(&other).unwrap();
    let r = confirm(
        &store,
        edit_request(
            tmp.path(),
            serde_json::json!({"watch":[other],"forget":[tmp.path().join("projects")],"protectFolders":[other]}),
        ),
    );
    assert_eq!(r.drives[0].folders, vec![canonicalize(&other).unwrap()]);
}
#[test]
fn storage_home() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    let home = tmp.path().join("home");
    fs::create_dir(&home).unwrap();
    let mut r = edit_request(
        tmp.path(),
        serde_json::json!({"home":home,"routes":["cargo"]}),
    );
    r.plan = store.protect(&r).unwrap().plan;
    assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
    fs::rename(&home, tmp.path().join("gone")).unwrap();
    fs::create_dir(&home).unwrap();
    r.yes = true;
    r.dry_run = false;
    assert!(store.protect(&r).is_err());
}
#[test]
fn storage_override() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    fs::write(
        tmp.path().join("projects/AGENTS.md"),
        r#"SECRET=private TMP=S:\jest-tmp"#,
    )
    .unwrap();
    let json = status_json(&store);
    assert!(json["overrides"][0].as_str().unwrap().contains("AGENTS.md"));
    assert!(!json.to_string().contains("private TMP"));
}

#[test]
fn storage_regression_protected_descendant_blocks_whole_unit() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    let session =
        quickthorn_testkit::storage::cargo_session(&tmp.path().join("projects/a"), 1, false)
            .unwrap();
    let protected = session.join("keep");
    fs::create_dir(&protected).unwrap();
    confirm(
        &store,
        edit_request(
            tmp.path(),
            serde_json::json!({"protectFolders":[protected]}),
        ),
    );
    let p = policy(&store.dir).unwrap();
    assert!(tools::skip(&p, &session, "Cargo incremental"));
    assert!(!tools::skip(
        &p,
        &tmp.path().join("projects/a/target"),
        "Cargo output"
    ));
}

#[test]
fn storage_regression_partial_after_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    let root = tmp.path().join("projects");
    for i in 0..140 {
        fs::write(root.join(format!("file{i}")), b"").unwrap();
    }
    run_check(&store);
    let mut index = read::<serde_json::Value>(&store.dir, "inventory.json")
        .unwrap()
        .unwrap();
    index["summary"]["blocked"] = serde_json::json!(["previously inaccessible"]);
    save(&store.dir, "inventory.json", &index).unwrap();
    for _ in 0..3 {
        run_check(&store);
    }
    let report = status_json(&store);
    assert_eq!(report["inventory"]["state"], "partial");
    assert_eq!(report["inventory"]["visited"], 140);
    assert!(report["lastCheck"].is_number());
}

#[test]
fn storage_regression_upgrade_keeps_only_previously_granted_cargo() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    let mut p = policy(&store.dir).unwrap();
    p.version = 1;
    p.automatic = true;
    p.scheduled = true;
    save(&store.dir, SETTINGS, &p).unwrap();
    let report = store
        .protect(&StorageRequest {
            action: StorageAction::Cancel,
            yes: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(report.preferences.cleanup_tools, ["cargo"]);
    assert!(report.preferences.routes.is_empty());
}

#[test]
fn storage_pnpm_and_declared_only_are_distinct() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    let root = tmp.path().join("projects");
    fs::write(
        root.join("package.json"),
        r#"{"dependencies":{"jest":"^30"}}"#,
    )
    .unwrap();
    fs::create_dir_all(root.join("jest-tmp")).unwrap();
    let probe = || {
        status_json(&store)["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| {
                t["id"] == "jest"
                    && t["evidence"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|e| e.as_str().unwrap().contains(".pnpm"))
            })
    };
    assert!(!probe());
    let pkg = root.join("node_modules/.pnpm/jest@30/node_modules/jest");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("package.json"),
        r#"{"name":"jest","version":"30"}"#,
    )
    .unwrap();
    assert!(probe());
}

#[test]
fn storage_add_keeps_existing_goal() {
    let tmp = tempfile::tempdir().unwrap();
    let store = monitored(tmp.path());
    let folder = tmp.path().join("new");
    fs::create_dir(&folder).unwrap();
    let r = confirm(
        &store,
        edit_request(
            tmp.path(),
            serde_json::json!({"watch":[folder],"keepFree":""}),
        ),
    );
    assert_eq!(r.drives[0].reserve, 1 << 20);
    assert_eq!(r.drives[0].folders.len(), 2);
}

#[test]
fn storage_regression_first_check_reports_the_reading_it_published() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("projects");
    fs::create_dir(&root).unwrap();
    let store = ManagedStore::at(tmp.path().join("config"));
    let schedule = Schedule::default();
    let ask = |request: StorageRequest| {
        store
            .protect_with(&request, &schedule, &BTreeMap::new())
            .unwrap()
    };
    let mut setup = StorageRequest {
        action: StorageAction::Configure,
        watch: vec![root],
        keep_free: "1M".into(),
        dry_run: true,
        ..Default::default()
    };
    setup.plan = ask(setup.clone()).plan;
    setup.dry_run = false;
    setup.yes = true;
    assert_eq!(ask(setup).health, "Waiting for a successful check");
    let check = StorageRequest {
        action: StorageAction::Check,
        ..Default::default()
    };
    let preview = ask(StorageRequest {
        dry_run: true,
        ..check.clone()
    });
    assert!(preview.last_check.is_none());
    assert_eq!(preview.health, "Waiting for a successful check");
    let _worker = reclaim::lock(&store.dir).unwrap();
    let report = ask(check);
    assert!(report.in_progress);
    assert!(report.last_check.is_some());
    assert_eq!(report.health, "Monitoring only");
    assert_eq!(report.health, ask(StorageRequest::default()).health);
}
