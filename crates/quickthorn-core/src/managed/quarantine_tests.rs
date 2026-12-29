use super::*;
use quickthorn_api::{ManagedConfigEdit, ManagedRootMode};
use quickthorn_vfs::{MountTable, MountedProvider, VfsProvider};

struct ReceiptCollision(MountedProvider);

impl VfsProvider for ReceiptCollision {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.0.capabilities()
    }

    fn capture_directory_relocation_identity(
        &self,
        path: &VPath,
    ) -> quickthorn_vfs::Result<String> {
        self.0.capture_directory_relocation_identity(path)
    }

    #[allow(clippy::unwrap_used)] // Test fixture fault injection.
    fn supports_guarded_relocation(&self, from: &VPath, to: &VPath) -> bool {
        if from.display().ends_with("/b-stop") {
            let target = self.0.to_os_path(to).unwrap();
            let mut receipt_name = target.as_os_str().to_os_string();
            receipt_name.push(".receipt.json");
            fs::create_dir(receipt_name).unwrap();
        }
        self.0.supports_guarded_relocation(from, to)
    }
}

#[test]
fn failed_receipt_publication_preserves_completed_rows_and_recovery_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("managed");
    fs::create_dir(&root).unwrap();
    let store = ManagedStore::at(temp.path().join("config"));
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
    for name in ["a-move", "b-stop", "c-keep"] {
        let folder = root.join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(
            folder.join(".quickthorn-lease.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "quickthorn.lease/v1",
                "kind": "tmp",
                "producer": "managed-apply-test",
                "created": "2000-01-01T00:00:00Z",
                "path": folder.canonicalize().unwrap(),
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(folder.join("data.txt"), name).unwrap();
    }
    let file = temp.path().join("plan.json");
    let plan = store.plan(Some("fixture"), Some(&file)).unwrap();
    assert!(
        plan.folders
            .iter()
            .all(|row| row.verdict == ManagedVerdict::Quarantine),
        "{plan:#?}"
    );
    let provider = Arc::new(ReceiptCollision(MountedProvider::new(
        MountTable::platform_local(),
    )));
    let report = store
        .apply(&ManagedApplyCommand { plan: file }, |queue| {
            let journal = quickthorn_ops::Journal::open(queue.join("queue.jsonl")).unwrap();
            Ok(Arc::new(Engine::open(provider, journal, |_| {}).unwrap()))
        })
        .unwrap();
    let report = serde_json::to_value(report).unwrap();
    assert!(report["queue"].is_string(), "{report:#}");
    let rows = report["folders"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{report:#}");
    assert_eq!(report["quarantinedBytes"].as_u64(), plan.folders[0].bytes);
    assert_eq!(rows[0]["status"], "quarantined");
    assert!(Path::new(rows[0]["receipt"].as_str().unwrap()).is_file());
    assert_eq!(
        fs::read(Path::new(rows[0]["destination"].as_str().unwrap()).join("data.txt")).unwrap(),
        b"a-move"
    );
    assert_eq!(rows[1]["status"], "failed");
    assert!(rows[1]["job"].is_number());
    assert!(Path::new(rows[1]["pendingReceipt"].as_str().unwrap()).is_file());
    assert!(report["stopReason"].is_string());
    assert_eq!(report["notAttempted"], 1);
    assert!(root.join("c-keep").exists());
}
