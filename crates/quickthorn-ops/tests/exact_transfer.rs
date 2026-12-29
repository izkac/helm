//! Exact transfer plans retain strict destination semantics across recovery.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_ops::{ConflictPolicy, Engine, ErrorPolicy, JobRequest, JobSpec, JobState, Journal};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsError, VfsProvider};
use std::sync::Arc;
fn p(s: &str) -> VPath {
    VPath::parse(s).unwrap()
}
fn open(vfs: Arc<dyn VfsProvider + Send + Sync>, path: &std::path::Path) -> Engine {
    Engine::open_with_provider_identity(
        vfs,
        quickthorn_ops::ProviderIdentity::new("fake:exact"),
        Journal::open(path).unwrap(),
        |_| {},
    )
    .unwrap()
}
fn bytes(vfs: &FakeVfs, s: &str) -> Vec<u8> {
    vfs.read(&p(s)).unwrap().read_to_end().unwrap()
}

fn raw_name() -> std::ffi::OsString {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[b'a' as u16, 0xd800])
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![b'a', 0xff])
    }
}

#[test]
fn exact_raw_source_recovers_original_identity_instead_of_lossy_decoy() {
    let raw = raw_name();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/out")
            .file_named("/src", raw.clone(), 5)
            .file_named("/src", raw.to_string_lossy().to_string(), 9)
            .build(),
    );
    let mut source = p("/src");
    source.push(quickthorn_vfs::VfsName::from(raw));
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("queue.jsonl");
    let id;
    {
        let engine = open(vfs.clone(), &journal);
        id = engine
            .submit(JobSpec::new(
                JobRequest::CopyTo {
                    source: source.clone(),
                    target: p("/out/exact"),
                },
                ConflictPolicy::Fail,
            ))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
    }
    let text = std::fs::read_to_string(&journal).unwrap();
    let mut prefix = String::new();
    for line in text.lines() {
        prefix.push_str(line);
        prefix.push('\n');
        if line.contains("\"Planned\"") {
            break;
        }
    }
    std::fs::write(&journal, prefix).unwrap();
    vfs.delete(&p("/out/exact"), quickthorn_vfs::DeleteMode::Single)
        .unwrap();
    let engine = open(vfs.clone(), &journal);
    assert_eq!(engine.job(id).unwrap().state, JobState::Queued);
    engine.resume_recovered_job(id).unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(
        bytes(&vfs, "/out/exact"),
        vfs.read(&source).unwrap().read_to_end().unwrap()
    );
    assert_eq!(bytes(&vfs, "/out/exact").len(), 5);
}

#[test]
fn exact_tree_raw_descendant_completes_and_compacts_exact_effect_paths() {
    let raw = raw_name();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/tree")
            .file_named("/tree", raw.clone(), 5)
            .dir("/out")
            .build(),
    );
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("queue.jsonl");
    let id;
    {
        let engine = open(vfs.clone(), &journal);
        id = engine
            .submit(JobSpec::new(
                JobRequest::CopyTo {
                    source: p("/tree"),
                    target: p("/out/exact"),
                },
                ConflictPolicy::Fail,
            ))
            .unwrap();
        assert_eq!(
            engine.wait(id),
            Some(JobState::Completed),
            "{:?}",
            engine.failures(id, 0, 10)
        );
    }
    assert!(Journal::open(&journal).unwrap().compact().unwrap());
    let engine = open(vfs.clone(), &journal);
    assert_eq!(engine.job(id).unwrap().state, JobState::Completed);
    let mut target = p("/out/exact");
    target.push(quickthorn_vfs::VfsName::from(raw));
    assert_eq!(vfs.read(&target).unwrap().read_to_end().unwrap().len(), 5);
    let undo = engine.undo_status();
    assert!(
        matches!(undo, quickthorn_ops::EngineUndoStatus::Ready(_)),
        "raw effects must survive without losing ownership: {undo:?}"
    );
}

#[test]
fn native_overlay_version_and_malformed_records_refuse_without_lossy_fallback() {
    let raw = raw_name();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/tree")
            .file_named("/tree", raw, 5)
            .dir("/out")
            .build(),
    );
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("queue.jsonl");
    {
        let engine = open(vfs.clone(), &journal);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![p("/tree")],
                    destination: p("/out"),
                },
                ConflictPolicy::Fail,
            ))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
    }
    let text = std::fs::read_to_string(&journal).unwrap();
    let records = text
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .collect::<Vec<_>>();
    let submitted = records
        .iter()
        .position(|r| r.get("Submitted").is_some())
        .unwrap();
    let first_native = text
        .lines()
        .position(|l| l.contains("native_segments"))
        .unwrap();
    let declared = records.iter().position(|r| r["Version"] == 6).unwrap();
    assert!(
        submitted < declared && declared < first_native,
        "raw child is unknown until Item, still declare6 first: {records:?}"
    );
    let wrong_version = tmp.path().join("old.jsonl");
    std::fs::write(
        &wrong_version,
        text.lines()
            .filter(|l| !l.contains("\"Version\":6"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
    assert!(Journal::open(&wrong_version).is_err());
    let escaped_old = tmp.path().join("escaped-old.jsonl");
    let old_text = std::fs::read_to_string(&wrong_version)
        .unwrap()
        .replace("\"native_segments\"", r#""native_\u0073egments""#);
    std::fs::write(&escaped_old, old_text).unwrap();
    assert!(
        Journal::open(&escaped_old).is_err(),
        "escaped native key under format3 must refuse"
    );
    let raw_record = records[first_native].clone();
    let mut accepted = Vec::new();
    for mutation in [
        "foreign",
        "malformed",
        "duplicate",
        "index",
        "nul",
        "separator",
        "traversal",
    ] {
        let mut value = raw_record.clone();
        let item = value
            .get_mut("Item")
            .expect("first raw shape is planned child");
        let path = item.get_mut("target").unwrap();
        match mutation {
            "foreign" => {
                path["native_segments"][0]["encoding"] = serde_json::json!("foreign-platform")
            }
            "malformed" => path["native_segments"][0]["value"] = serde_json::json!("not hex"),
            "duplicate" => {
                let duplicate = path["native_segments"][0].clone();
                path["native_segments"]
                    .as_array_mut()
                    .unwrap()
                    .push(duplicate);
            }
            "index" => path["native_segments"][0]["index"] = serde_json::json!(999),
            invalid => {
                let name = match invalid {
                    "nul" => std::ffi::OsString::from("\0"),
                    "separator" => std::ffi::OsString::from("../escape"),
                    _ => std::ffi::OsString::from(".."),
                };
                let (encoding, encoded) = quickthorn_platform::native_names::encode(&name);
                let index = path["native_segments"][0]["index"].as_u64().unwrap() as usize;
                path["native_segments"][0]["encoding"] = serde_json::json!(encoding);
                path["native_segments"][0]["value"] = serde_json::json!(encoded);
                path["segments"][index] = serde_json::json!(name.to_string_lossy());
            }
        }
        let bad = tmp.path().join(format!("invalid-{mutation}.jsonl"));
        let line = serde_json::to_string(&value)
            .unwrap()
            .replace("\"native_segments\":", "\"native_segments\" : ");
        std::fs::write(&bad, format!("{{\"Version\":6}}\n{line}\n")).unwrap();
        if Journal::open(&bad).is_ok() {
            accepted.push(mutation.to_string());
        }
        let escaped = tmp.path().join(format!("escaped-{mutation}.jsonl"));
        std::fs::write(
            &escaped,
            format!(
                "{{\"Version\":6}}\n{}\n",
                line.replace("\"native_segments\"", r#""native_\u0073egments""#)
            ),
        )
        .unwrap();
        if Journal::open(&escaped).is_ok() {
            accepted.push(format!("escaped-{mutation}"));
        }
    }
    assert!(
        accepted.is_empty(),
        "invalid native records must be fatal, accepted: {accepted:?}"
    );
    let mut name = raw_name();
    name.push(":virtual\\leaf");
    let path = VPath::from_segments(vec![quickthorn_vfs::VfsName::from(name)]);
    let effect =
        quickthorn_ops::EffectPath::new(quickthorn_ops::ProviderIdentity::new("virtual"), path);
    let value = serde_json::to_value(&effect).unwrap();
    assert_eq!(
        serde_json::from_value::<quickthorn_ops::EffectPath>(value).unwrap(),
        effect,
        "provider-valid virtual component must survive"
    );
}

#[test]
fn unicode_records_keep_their_shape_and_legacy_inexact_paths_stay_refused() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a", b"payload")
            .dir("/out")
            .build(),
    );
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("queue.jsonl");
    let id;
    {
        let engine = open(vfs.clone(), &journal);
        id = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![p("/a")],
                    destination: p("/out"),
                },
                ConflictPolicy::Fail,
            ))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
    }
    let text = std::fs::read_to_string(&journal).unwrap();
    assert!(!text.contains("native_segments"));
    let mut records = text
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .collect::<Vec<_>>();
    assert!(!records.iter().any(|r| r["Version"] == 6));
    let submitted = records
        .iter_mut()
        .find(|r| r.get("Submitted").is_some())
        .unwrap();
    assert_eq!(
        submitted["Submitted"]["request"]["Copy"]["sources"][0],
        serde_json::json!({"segments":["a"],"exact":true})
    );
    submitted["Submitted"]["request"]["Copy"]["sources"][0]["exact"] = serde_json::json!(false);
    let mut prefix = String::new();
    for record in records {
        let line = serde_json::to_string(&record).unwrap();
        prefix.push_str(&line);
        prefix.push('\n');
        if record.get("Planned").is_some() {
            break;
        }
    }
    std::fs::write(&journal, prefix).unwrap();
    vfs.delete(&p("/out/a"), quickthorn_vfs::DeleteMode::Single)
        .unwrap();
    let engine = open(vfs.clone(), &journal);
    assert_eq!(engine.job(id).unwrap().state, JobState::Failed);
    assert!(engine.resume_recovered_job(id).is_err());
    assert!(vfs.metadata(&p("/out/a")).is_err());
    assert_eq!(bytes(&vfs, "/a"), b"payload");
}

#[test]
fn exact_continue_declares_version_before_request_and_compaction_preserves_move_kind() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a", b"exact bytes")
            .dir("/out")
            .build(),
    );
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("queue.jsonl");
    let id;
    {
        let engine = open(vfs.clone(), &journal);
        id = engine
            .submit(JobSpec::new(
                JobRequest::MoveTo {
                    source: p("/a"),
                    target: p("/out/moved"),
                },
                ConflictPolicy::Fail,
            ))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
    }
    assert_eq!(bytes(&vfs, "/out/moved"), b"exact bytes");
    assert!(vfs.metadata(&p("/a")).is_err());
    let lines = std::fs::read_to_string(&journal)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .collect::<Vec<_>>();
    let submitted = lines
        .iter()
        .position(|l| l.get("Submitted").is_some())
        .unwrap();
    assert!(
        lines[..submitted].iter().any(|l| l["Version"] == 6),
        "new exact request under Continue must declare format before Submitted: {lines:?}"
    );
    assert!(Journal::open(&journal).unwrap().compact().unwrap());
    let engine = open(vfs.clone(), &journal);
    let j = engine.job(id).unwrap();
    assert_eq!(j.verb, "move");
    assert_eq!(j.state, JobState::Completed);
    assert_eq!(bytes(&vfs, "/out/moved"), b"exact bytes");
}

#[test]
fn exact_copy_refuses_unsupported_no_replace_and_reopen_keeps_tree_strict() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/tree")
            .file_with_content("/tree/a", b"tree payload")
            .dir("/out")
            .file_with_content("/out/occupied", b"keep")
            .build(),
    );
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("queue.jsonl");
    let id;
    {
        let engine = open(vfs.clone(), &journal);
        let witness = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: p("/witness"),
                },
                ConflictPolicy::Fail,
            ))
            .unwrap();
        assert_eq!(engine.wait(witness), Some(JobState::Completed));
        id = engine
            .submit(
                JobSpec::new(
                    JobRequest::CopyTo {
                        source: p("/tree"),
                        target: p("/out/occupied"),
                    },
                    ConflictPolicy::Ask,
                )
                .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    }
    assert!(Journal::open(&journal).unwrap().compact().unwrap());
    let engine = open(vfs.clone(), &journal);
    let j = engine.job(id).unwrap();
    assert!(!j.awaiting_resume);
    engine
        .resolve_conflict_named_observed(id, "chosen", Some(j.generation))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(bytes(&vfs, "/out/chosen/a"), b"tree payload");
    assert_eq!(bytes(&vfs, "/out/occupied"), b"keep");
    vfs.schedule(
        FaultRule::fail(OpKind::NoReplacePublish, VfsError::no_replace_unsupported())
            .on_path(&p("/out/strict")),
    );
    let failed = engine
        .submit(JobSpec::new(
            JobRequest::CopyTo {
                source: p("/tree/a"),
                target: p("/out/strict"),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert_eq!(engine.wait(failed), Some(JobState::CompletedWithErrors));
    assert!(vfs.metadata(&p("/out/strict")).is_err());
}

#[test]
fn exact_recovered_plan_retains_strict_publication_without_named_answer() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a", b"payload")
            .dir("/out")
            .build(),
    );
    let tmp = tempfile::tempdir().unwrap();
    let journal = tmp.path().join("queue.jsonl");
    let id;
    {
        let engine = open(vfs.clone(), &journal);
        id = engine
            .submit(JobSpec::new(
                JobRequest::CopyTo {
                    source: p("/a"),
                    target: p("/out/exact"),
                },
                ConflictPolicy::Fail,
            ))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
    }
    let text = std::fs::read_to_string(&journal).unwrap();
    let mut prefix = String::new();
    for line in text.lines() {
        prefix.push_str(line);
        prefix.push('\n');
        if line.contains("\"Planned\"") {
            break;
        }
    }
    std::fs::write(&journal, prefix).unwrap();
    vfs.delete(&p("/out/exact"), quickthorn_vfs::DeleteMode::Single)
        .unwrap();
    vfs.schedule(
        FaultRule::fail(OpKind::NoReplacePublish, VfsError::no_replace_unsupported())
            .on_path(&p("/out/exact")),
    );
    let engine = open(vfs.clone(), &journal);
    assert!(engine.job(id).unwrap().awaiting_resume);
    engine.resume_recovered_job(id).unwrap();
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert!(vfs.metadata(&p("/out/exact")).is_err());
    assert_eq!(bytes(&vfs, "/a"), b"payload");
}

#[cfg(windows)]
struct Projected {
    inner: Arc<FakeVfs>,
    native: quickthorn_vfs::LocalProvider,
}
#[cfg(windows)]
impl VfsProvider for Projected {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn list(
        &self,
        p: &VPath,
        o: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.inner.list(p, o)
    }
    fn metadata(&self, p: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.inner.metadata(p)
    }
    fn project_os_path(&self, p: &VPath) -> quickthorn_vfs::Result<std::path::PathBuf> {
        self.native.project_os_path(p)
    }
    fn read(&self, p: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.inner.read(p)
    }
    fn write(
        &self,
        p: &VPath,
        o: quickthorn_vfs::WriteOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::WriteHandle> {
        self.inner.write(p, o)
    }
    fn mkdir(&self, p: &VPath) -> quickthorn_vfs::Result<()> {
        self.inner.mkdir(p)
    }
    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        _: quickthorn_vfs::RenameOptions,
    ) -> quickthorn_vfs::Result<()> {
        Err(VfsError::CrossDevice {
            from: from.display(),
            to: to.display(),
        })
    }
    fn delete(&self, p: &VPath, o: quickthorn_vfs::DeleteMode) -> quickthorn_vfs::Result<()> {
        self.inner.delete(p, o)
    }
}
#[cfg(windows)]
#[test]
fn exact_move_expansion_validates_native_descendants_before_any_write() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/tree")
            .file_with_content("/tree/Z:reset", b"unsafe native geometry")
            .dir("/out")
            .build(),
    );
    for op in [OpKind::Write, OpKind::Mkdir, OpKind::Delete] {
        vfs.schedule(FaultRule::delay(op, std::time::Duration::ZERO));
    }
    let native = tempfile::tempdir().unwrap();
    let projected = Arc::new(Projected {
        inner: vfs.clone(),
        native: quickthorn_vfs::LocalProvider::new(native.path().to_path_buf()),
    });
    let engine = Engine::new(projected, |_| {});
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::MoveTo {
                    source: p("/tree"),
                    target: p("/out/new"),
                },
                ConflictPolicy::Ask,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert!(
        vfs.metadata(&p("/out/new")).is_err(),
        "invalid descendant must refuse before even creating the target root"
    );
    assert!(
        vfs.fault_reports().iter().all(|r| r.calls_seen == 0),
        "no destination/source mutation allowed"
    );
    assert_eq!(bytes(&vfs, "/tree/Z:reset"), b"unsafe native geometry");
    assert_eq!(
        std::fs::read_dir(native.path()).unwrap().count(),
        0,
        "pure projection performs no native I/O"
    );
}

#[cfg(windows)]
#[test]
fn exact_deferred_validates_native_root_before_enqueue() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a", b"payload")
            .dir("/out")
            .build(),
    );
    let native = tempfile::tempdir().unwrap();
    let engine = Engine::new(
        Arc::new(Projected {
            inner: vfs.clone(),
            native: quickthorn_vfs::LocalProvider::new(native.path().to_path_buf()),
        }),
        |_| {},
    );
    let result = engine.submit_deferred(JobSpec::new(
        JobRequest::CopyTo {
            source: p("/a"),
            target: p("/out/Z:reset"),
        },
        ConflictPolicy::Ask,
    ));
    assert!(
        result.is_err(),
        "pure projection must refuse before a job exists: {result:?}"
    );
    assert!(engine.jobs().is_empty());
    assert_eq!(std::fs::read_dir(native.path()).unwrap().count(), 0);
}
