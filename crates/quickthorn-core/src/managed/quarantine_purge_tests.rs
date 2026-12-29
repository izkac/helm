use std::fs;

use quickthorn_api::{
    ManagedConfigEdit, ManagedPurgeCommand, ManagedPurgeMode, ManagedPurgeStatus, ManagedRootMode,
};
use quickthorn_platform::trash::FakeTrash;

use super::super::plan_file::{canonicalize, plan_identity};
use super::super::quarantine_store::{plain_identity, write_new_json, Receipt};
use super::*;

#[test]
fn trash_refusal_puts_the_folder_back_and_success_reports_no_space_freed() {
    let temp = tempfile::tempdir().unwrap();
    let base = canonicalize(temp.path()).unwrap();
    let store = ManagedStore::at(base.join("config"));
    let root = base.join("managed");
    fs::create_dir(&root).unwrap();
    store
        .edit_config(
            ManagedConfigEdit::AddRoot {
                id: "scratch".into(),
                mode: ManagedRootMode::Observe,
                path: Some(root.display().to_string()),
            },
            false,
        )
        .unwrap();
    store
        .edit_config(
            ManagedConfigEdit::Set {
                setting: "root.scratch.quarantine_days".into(),
                value: "0".into(),
            },
            false,
        )
        .unwrap();

    let time = now();
    let location = Location::open(&root, time).unwrap();
    let original = root.join("fixture");
    let (destination, _, receipt, _) = location.next_paths(&original).unwrap();
    fs::create_dir(&destination).unwrap();
    let contents = b"quarantine test payload";
    fs::write(destination.join("data.txt"), contents).unwrap();
    write_new_json(
        &receipt,
        &Receipt {
            schema: "quickthorn.quarantine/v1".into(),
            root: "scratch".into(),
            plan_id: "a".repeat(64),
            original,
            destination: destination.clone(),
            staging: None,
            identity: plan_identity(&plain_identity(&destination).unwrap()),
            quarantined_at: time.to_rfc3339(),
            bytes: contents.len() as u64,
        },
    )
    .unwrap();
    let stage = location.date.join(format!(
        ".quickthorn-purging-{}",
        destination.file_name().unwrap().to_str().unwrap()
    ));
    let trash = FakeTrash::new();
    trash.refuse_path(stage.clone());
    let command = ManagedPurgeCommand {
        mode: ManagedPurgeMode::Trash,
        root: None,
    };

    let refused = store.purge(&command, &trash).unwrap();
    assert_eq!(refused.folders[0].status, ManagedPurgeStatus::Failed);
    assert_eq!(refused.folders[0].recovery.as_ref(), Some(&destination));
    assert_eq!(refused.freed_bytes, 0);
    assert_eq!(fs::read(destination.join("data.txt")).unwrap(), contents);
    assert!(receipt.is_file());
    assert!(!stage.exists());
    assert!(trash.moved_paths().is_empty());

    let trash = FakeTrash::new();
    let result = store.purge(&command, &trash).unwrap();
    assert_eq!(result.folders[0].status, ManagedPurgeStatus::Trashed);
    assert_eq!(result.freed_bytes, 0);
    assert_eq!(result.trashed_bytes, contents.len() as u64);
    assert!(!destination.exists());
    assert!(!stage.exists());
    assert!(!receipt.exists());
    assert_eq!(trash.moved_paths(), vec![stage]);
}
