use super::*;
use std::{fs, process::Command};

use crate::folder_identity::{
    FolderIdentity, FolderIdentityPort, IdentityCancelToken, IdentityCapture, OsFolderIdentity,
};

#[allow(clippy::panic, clippy::unwrap_used)] // Test fixture setup.
fn identity(path: &Path) -> FolderIdentity {
    match OsFolderIdentity
        .capture(path, &IdentityCancelToken::default())
        .unwrap()
    {
        IdentityCapture::Captured(identity) => identity,
        other => panic!("missing folder identity: {other:?}"),
    }
}

#[test]
fn checked_directory_rename_refuses_a_junction_in_the_destination_chain() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    fs::create_dir(&source).unwrap();
    let real_parent = tmp.path().join("other").join("date");
    fs::create_dir_all(&real_parent).unwrap();
    let alias = tmp.path().join("quarantine");
    let target = real_parent.parent().unwrap();
    let junction = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&alias)
        .arg(target)
        .output()
        .unwrap();
    assert!(
        junction.status.success(),
        "{}",
        String::from_utf8_lossy(&junction.stderr)
    );

    let result = rename_checked_directory(
        &source,
        &alias.join("date").join("moved"),
        &identity(&source),
        &identity(&real_parent),
        crate::fs_no_follow::entry_identity(&source).unwrap()[3],
    );
    assert!(result.is_err(), "rename followed the destination junction");
    assert!(source.is_dir());
    assert!(!real_parent.join("moved").exists());
}

#[test]
fn checked_directory_parent_binding_prevents_an_ancestor_rename() {
    use windows::Win32::Storage::FileSystem::FILE_READ_DATA;

    let tmp = tempfile::tempdir().unwrap();
    let original = tmp.path().join("quarantine");
    let alternate = tmp.path().join("moved-quarantine");
    let parent = original.join("date");
    fs::create_dir_all(&parent).unwrap();
    let route = bind_windows_parent(&parent.join("entry"), FILE_READ_DATA.0).unwrap();
    assert!(fs::rename(&original, &alternate).is_err());
    assert!(parent.is_dir());
    drop(route);
    fs::rename(&original, &alternate).unwrap();
    assert!(alternate.join("date").is_dir());
}
