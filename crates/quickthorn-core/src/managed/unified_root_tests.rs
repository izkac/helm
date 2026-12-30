use std::fs;
use std::path::Path;
use std::sync::Arc;

use chrono::DateTime;
use quickthorn_api::{
    ManagedApplyCommand, ManagedApplyOutcome, ManagedFolderCommand, ManagedLeaseState,
    ManagedRestoreCommand, ManagedRootLayout, ManagedRootMode,
};
use quickthorn_ops::{Engine, Journal, ProviderIdentity};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountedProvider, VPath};
use serde_json::json;

use super::config::{Documents, EffectiveRoot};
use super::plan_file::{canonicalize, plan_identity};
use super::quarantine_actions::RecordedFolder;
use super::quarantine_store::{plain_identity, Location, Receipt};
use super::{report, ManagedStore};

#[test]
fn fake_vfs_by_kind_root_scans_buckets_skips_symlink_buckets_and_preserves_safety() {
    let path = Path::new(if cfg!(windows) {
        r"C:\managed"
    } else {
        "/managed"
    });
    let root = EffectiveRoot {
        id: "main".into(),
        mode: ManagedRootMode::Allocate,
        path: Some(path.into()),
        kind: None,
        kinds: Some(vec!["all".into()]),
        layout: ManagedRootLayout::ByKind,
        retain_days: None,
        quarantine_days: None,
        auto_quarantine: None,
        auto_purge: None,
        low_free_space_bytes: None,
    };
    let documents = Documents::default();
    let config = documents.validate(Path::new("/settings")).unwrap();
    let tmp_job_path = serde_json::to_string(&path.join("tmp").join("job-1")).unwrap();
    let fake = FakeVfs::builder()
        .dir("/tmp")
        .dir("/tmp/job-1")
        .file_with_content(
            "/tmp/job-1/.quickthorn-lease.json",
            format!(
                r#"{{"schema":"quickthorn.lease/v1","kind":"tmp","producer":"runner","created":"2026-12-03T08:00:00Z","path":{tmp_job_path}}}"#,
            ),
        )
        .dir("/cache")
        .dir("/cache/cargo-target")
        .file("/cache/cargo-target/a.o", 128)
        .symlink("/evidence", Some(quickthorn_vfs::TargetKind::Dir))
        .dir("/.quickthorn-quarantine")
        .dir("/.quickthorn-quarantine/2026-12-03")
        .build();

    let mut budget = 100;
    let report = report::scan_root(
        &fake,
        &VPath::root(),
        &root,
        &documents,
        &config,
        DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        &mut budget,
    );
    assert_eq!(report.folders.len(), 3, "folders: {:?}", report.folders);

    let cache_folder = report
        .folders
        .iter()
        .find(|f| f.path.ends_with("cargo-target"))
        .expect("cache bucket child");
    assert_eq!(cache_folder.kind.as_deref(), Some("cache"));
    assert_eq!(cache_folder.state, ManagedLeaseState::Unclassified);

    let tmp_folder = report
        .folders
        .iter()
        .find(|f| f.path.ends_with("job-1"))
        .expect("tmp bucket child");
    assert_eq!(tmp_folder.kind.as_deref(), Some("tmp"));
    assert_eq!(tmp_folder.state, ManagedLeaseState::Bound);

    let link_bucket = report
        .folders
        .iter()
        .find(|f| f.path.ends_with("evidence"))
        .expect("symlink bucket reported as link");
    assert_eq!(link_bucket.state, ManagedLeaseState::Link);
}

fn setup_by_kind_store(dir: &Path) -> (ManagedStore, std::path::PathBuf, std::path::PathBuf) {
    let cfg_dir = dir.join("cfg");
    let root = dir.join("unified");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&root).unwrap();
    let portable = r#"
version = 1

[[root]]
id = "main"
mode = "allocate"
kinds = ["all"]
layout = "by-kind"
"#;
    let local = format!(
        "version = 1\n[paths]\nmain = {}\n",
        toml::Value::String(root.display().to_string()),
    );
    fs::write(cfg_dir.join("managed.toml"), portable).unwrap();
    fs::write(cfg_dir.join("managed.local.toml"), local).unwrap();
    let canon_root = canonicalize(&root).unwrap();
    (ManagedStore::at(&cfg_dir), cfg_dir, canon_root)
}

#[test]
fn by_kind_apply_and_restore_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let (store, _, root) = setup_by_kind_store(tmp.path());
    let expired = root.join("tmp").join("old-job");
    fs::create_dir_all(&expired).unwrap();
    fs::write(expired.join("payload.txt"), b"keep-safe").unwrap();
    let lease = json!({
        "schema": "quickthorn.lease/v1",
        "kind": "tmp",
        "producer": "test",
        "created": "2020-01-01T00:00:00Z",
        "retainUntil": "2020-01-02T00:00:00Z",
        "path": expired.display().to_string(),
    });
    fs::write(
        expired.join(".quickthorn-lease.json"),
        serde_json::to_vec(&lease).unwrap(),
    )
    .unwrap();
    quickthorn_testkit::age_folder(&expired).unwrap();

    let plan_path = tmp.path().join("plan.json");
    let plan = store.plan(Some("main"), Some(&plan_path)).unwrap();
    assert_eq!(plan.folders.len(), 1);
    assert_eq!(
        plan.folders[0].verdict,
        quickthorn_api::ManagedVerdict::Quarantine
    );

    let report = store
        .apply(&ManagedApplyCommand { plan: plan_path }, |queue_dir| {
            let journal = Journal::open(queue_dir.join("queue.jsonl")).unwrap();
            let engine = Engine::open_with_provider_identity(
                Arc::new(MountedProvider::platform_local()),
                ProviderIdentity::new("local:test-by-kind"),
                journal,
                |_| {},
            )
            .unwrap();
            Ok(Arc::new(engine))
        })
        .unwrap();
    assert_eq!(report.folders.len(), 1);
    let receipt = match &report.folders[0].outcome {
        ManagedApplyOutcome::Quarantined { receipt, .. } => std::path::PathBuf::from(receipt),
        other => panic!("expected Quarantined outcome, got {other:?}"),
    };
    assert!(
        !expired.exists(),
        "original folder should be moved to quarantine"
    );

    let restored = store
        .restore(&ManagedRestoreCommand { receipt })
        .expect("restore by-kind folder from quarantine");
    assert_eq!(restored.restored, expired);
    assert_eq!(fs::read(expired.join("payload.txt")).unwrap(), b"keep-safe");
}

#[test]
fn by_kind_pending_receipt_validates_bucket_staging_and_rejects_root_staging() {
    let tmp = tempfile::tempdir().unwrap();
    let (store, cfg_dir, root) = setup_by_kind_store(tmp.path());
    let config = store.config().unwrap().effective;
    let config_dir = canonicalize(&cfg_dir).unwrap();
    let bucket = root.join("tmp");
    let original = bucket.join("old-job");
    fs::create_dir_all(&original).unwrap();
    let id = "0123456789abcdef";
    let date_time = DateTime::parse_from_rfc3339("2026-12-06T10:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let location = Location::open(&root, date_time).unwrap();
    let name = format!("{id}-old-job");
    let destination = location.date.join(&name);
    let pending_path = location.date.join(format!("{name}.pending.json"));
    let identity = plan_identity(&plain_identity(&original).unwrap());

    // Staging inside the kind bucket beside `original` is accepted
    let bucket_staging = bucket.join(format!(".quickthorn-staging.relocation.quarantine-{id}"));
    let good_receipt = Receipt {
        schema: "quickthorn.quarantine/v1".into(),
        root: "main".into(),
        plan_id: "a".repeat(64),
        original: original.clone(),
        destination: destination.clone(),
        staging: Some(bucket_staging),
        identity: identity.clone(),
        quarantined_at: "2026-12-06T10:00:00Z".into(),
        bytes: 0,
    };
    fs::write(&pending_path, serde_json::to_vec(&good_receipt).unwrap()).unwrap();
    RecordedFolder::open_pending(&pending_path, &config, &config_dir)
        .expect("bucket-sibling staging path must be accepted for by-kind original");

    // Staging at root level instead of inside the kind bucket is rejected
    let root_staging = root.join(format!(".quickthorn-staging.relocation.quarantine-{id}"));
    let bad_receipt = Receipt {
        staging: Some(root_staging),
        ..good_receipt
    };
    fs::write(&pending_path, serde_json::to_vec(&bad_receipt).unwrap()).unwrap();
    let err = RecordedFolder::open_pending(&pending_path, &config, &config_dir)
        .err()
        .expect("root-level staging path must be rejected for by-kind original");
    assert!(
        err.to_string().contains("disagree"),
        "unexpected error: {err}"
    );
}

#[cfg(unix)]
#[test]
fn by_kind_unix_recovery_returns_parked_folder_to_bucket() {
    let tmp = tempfile::tempdir().unwrap();
    let (store, _, root) = setup_by_kind_store(tmp.path());
    let bucket = root.join("tmp");
    fs::create_dir_all(&bucket).unwrap();
    let id = "fedcba9876543210";
    let parked = bucket.join(format!(".quickthorn-staging.relocation.quarantine-{id}"));
    let original = bucket.join("interrupted-job");
    fs::create_dir_all(&parked).unwrap();
    fs::write(parked.join("data.txt"), b"recovered").unwrap();

    let date_time = DateTime::parse_from_rfc3339("2026-12-06T10:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let location = Location::open(&root, date_time).unwrap();
    let name = format!("{id}-interrupted-job");
    let destination = location.date.join(&name);
    let pending_path = location.date.join(format!("{name}.pending.json"));
    let identity = plan_identity(&plain_identity(&parked).unwrap());
    let receipt = Receipt {
        schema: "quickthorn.quarantine/v1".into(),
        root: "main".into(),
        plan_id: "b".repeat(64),
        original: original.clone(),
        destination,
        staging: Some(parked.clone()),
        identity,
        quarantined_at: "2026-12-06T10:00:00Z".into(),
        bytes: 9,
    };
    fs::write(&pending_path, serde_json::to_vec(&receipt).unwrap()).unwrap();

    let report = store.recover(Some("main")).unwrap();
    assert_eq!(report.entries.len(), 1);
    assert_eq!(
        report.entries[0].status,
        quickthorn_api::ManagedRecoveryStatus::Returned
    );
    assert!(!parked.exists());
    assert_eq!(fs::read(original.join("data.txt")).unwrap(), b"recovered");
}

#[test]
fn by_kind_allocate_refuses_linked_kind_bucket() {
    let tmp = tempfile::tempdir().unwrap();
    let (store, _, root) = setup_by_kind_store(tmp.path());
    let outside = tmp.path().join("outside-target");
    fs::create_dir_all(&outside).unwrap();
    let linked_bucket = root.join("tmp");

    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &linked_bucket).unwrap();
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &linked_bucket.display().to_string(),
                &outside.display().to_string(),
            ])
            .status()
            .expect("mklink /J");
        assert!(status.success(), "mklink /J failed");
    }

    let err = store
        .command(
            ManagedFolderCommand::New {
                kind: "tmp".into(),
                why: "should refuse link".into(),
                root: Some("main".into()),
                name: Some("blocked".into()),
            },
            false,
        )
        .expect_err("linked kind bucket must be refused at allocate time");
    assert!(
        err.to_string().contains("link"),
        "expected link refusal, got: {err}"
    );
    assert_eq!(
        fs::read_dir(&outside).unwrap().count(),
        0,
        "nothing may be created inside link target"
    );
}
