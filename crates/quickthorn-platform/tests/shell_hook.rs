use std::fs;
use std::path::PathBuf;

use quickthorn_platform::shell_hook::{
    install_block, remove_block, render_block, FakeShellProfileStore, OsShellProfileStore,
    ShellHookError, ShellHookKind, ShellProfileStore, MARKER_END, MARKER_START,
};

#[test]
fn t2_3_shell_hook_marker_blocks_round_trip_and_reject_corrupt_markers() {
    for shell in [
        ShellHookKind::Pwsh,
        ShellHookKind::Bash,
        ShellHookKind::Zsh,
        ShellHookKind::Fish,
    ] {
        let block = render_block(shell);
        assert!(block.starts_with(MARKER_START));
        assert!(block.ends_with(MARKER_END));

        for original in [
            b"".as_slice(),
            b"echo hi\n".as_slice(),
            b"echo hi".as_slice(),
            b"echo hi\r\nSet-Alias ll dir\r\n".as_slice(),
            b"echo hi\r\nSet-Alias ll dir".as_slice(),
        ] {
            let (installed, changed) = install_block(original, &block).expect("install");
            assert!(changed);
            let (reinstalled, changed_again) =
                install_block(&installed, &block).expect("reinstall");
            assert!(!changed_again);
            assert_eq!(reinstalled, installed);
            let (removed, did_remove) = remove_block(&installed).expect("remove");
            assert!(did_remove);
            assert_eq!(
                removed, original,
                "byte-exact round-trip failed for {shell:?}"
            );
        }
    }

    // Corrupt markers must be rejected without mutating
    let corrupt = format!("user line\n{MARKER_START}\nmissing end\n");
    let err = install_block(corrupt.as_bytes(), &render_block(ShellHookKind::Bash))
        .expect_err("unterminated marker must fail");
    assert!(matches!(err, ShellHookError::CorruptMarkers { .. }));

    // FakeShellProfileStore supports atomic write & read
    let store = FakeShellProfileStore::new();
    let path = PathBuf::from("/fake/profile");
    assert!(store.read_profile(&path).unwrap().is_none());
    store.write_profile_atomic(&path, b"hello\n").unwrap();
    assert_eq!(
        store.read_profile(&path).unwrap().as_deref(),
        Some(b"hello\n".as_slice())
    );
}

#[test]
fn remove_block_preserves_mid_file_user_lines_and_blank_lines() {
    let block = render_block(ShellHookKind::Bash);

    // User adds a blank line and trailing content after an installed block.
    let (mut with_block, _) = install_block(b"echo before\n", &block).expect("install");
    with_block.extend_from_slice(b"\necho after\n");
    let (removed, changed) = remove_block(&with_block).expect("remove");
    assert!(changed);
    assert_eq!(removed, b"echo before\n\necho after\n");

    // Hand-edited mid-file block with no extra blank line before it must not join lines.
    let tight = format!("echo before\n{block}\necho after\n");
    let (removed_tight, changed_tight) = remove_block(tight.as_bytes()).expect("remove tight");
    assert!(changed_tight);
    assert_eq!(removed_tight, b"echo before\necho after\n");

    // Snippet details: Fish checks $pipestatus[1], PowerShell joins array output.
    assert!(render_block(ShellHookKind::Fish).contains("$pipestatus[1]"));
    assert!(render_block(ShellHookKind::Pwsh).contains("@($__quickthorn_env) -join"));
}

#[test]
fn os_shell_profile_store_refuses_directories_relative_paths_and_symlinks() {
    let store = OsShellProfileStore::new();
    let temp = tempfile::tempdir().expect("tempdir");

    // Relative path is refused.
    let rel_err = store
        .read_profile(PathBuf::from("relative/.bashrc").as_path())
        .expect_err("relative path must fail");
    assert!(matches!(rel_err, ShellHookError::InvalidProfilePath { .. }));

    // Directory is refused for both read and write.
    let dir_path = temp.path().join("dir-profile");
    fs::create_dir(&dir_path).expect("mkdir");
    assert!(matches!(
        store.read_profile(&dir_path),
        Err(ShellHookError::InvalidProfilePath { .. })
    ));
    assert!(matches!(
        store.write_profile_atomic(&dir_path, b"test\n"),
        Err(ShellHookError::InvalidProfilePath { .. })
    ));

    // Normal file writes atomically and reads back cleanly.
    let real_file = temp.path().join("profile.sh");
    store
        .write_profile_atomic(&real_file, b"export FOO=1\n")
        .expect("write real file");
    assert_eq!(
        store.read_profile(&real_file).expect("read").as_deref(),
        Some(b"export FOO=1\n".as_slice())
    );

    // Symlink is refused when the OS allows creating one (always on Unix; on Windows
    // when Developer Mode / SeCreateSymbolicLinkPrivilege is enabled).
    let link_path = temp.path().join("profile-link.sh");
    #[cfg(unix)]
    let link_created = std::os::unix::fs::symlink(&real_file, &link_path).is_ok();
    #[cfg(windows)]
    let link_created = std::os::windows::fs::symlink_file(&real_file, &link_path).is_ok();

    if link_created {
        assert!(matches!(
            store.read_profile(&link_path),
            Err(ShellHookError::InvalidProfilePath { .. })
        ));
        assert!(matches!(
            store.write_profile_atomic(&link_path, b"overwrite\n"),
            Err(ShellHookError::InvalidProfilePath { .. })
        ));
    }
}
