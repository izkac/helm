use std::fs;

use super::*;
use crate::folder_identity::{
    FolderIdentityPort as _, IdentityCancelToken, IdentityCapture, OsFolderIdentity,
};

#[allow(clippy::panic, clippy::unwrap_used)] // Test fixture setup.
fn identity(path: &Path) -> FolderIdentity {
    let captured = OsFolderIdentity
        .capture(path, &IdentityCancelToken::default())
        .unwrap();
    let IdentityCapture::Captured(identity) = captured else {
        panic!("native identity unavailable at {}", path.display());
    };
    identity
}

#[test]
fn permanent_removal_refuses_a_replacement_and_reports_partial_removal() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let stage = parent.join(".quickthorn-purging-123");
    let preserved = parent.join("preserved");
    fs::create_dir(&stage).unwrap();
    let identified = identity(&stage);
    let containing = identity(&parent);
    fs::rename(&stage, &preserved).unwrap();
    fs::create_dir(&stage).unwrap();
    fs::write(stage.join("sentinel"), b"keep").unwrap();

    let mut freed = 0;
    assert!(remove_tree(&stage, &containing, &identified, 3, &mut freed).is_err());
    assert_eq!(freed, 0);
    assert_eq!(fs::read(stage.join("sentinel")).unwrap(), b"keep");
    assert!(preserved.is_dir());

    fs::write(stage.join("another"), b"keep").unwrap();
    let identified = identity(&stage);
    assert!(remove_tree(&stage, &containing, &identified, 1, &mut freed).is_err());
    assert_eq!(freed, 4);
    assert_eq!(fs::read_dir(&stage).unwrap().count(), 1);
    remove_tree(&stage, &containing, &identified, 1, &mut freed).unwrap();
    assert_eq!(freed, 8);
    assert!(!stage.exists());
    assert!(preserved.is_dir());
}
