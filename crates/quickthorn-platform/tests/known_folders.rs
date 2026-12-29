//! Native smoke runs in a separate process; deterministic parsing lives in unit tests.
#[cfg(any(windows, target_os = "linux"))]
use quickthorn_platform::known_folders::{KnownFolder, KnownFolders, OsKnownFolders};

#[cfg(windows)]
#[test]
fn known_folders_windows_profile_and_shell_folders_are_absolute() {
    let folders = OsKnownFolders;
    let home = folders.resolve(KnownFolder::Home).unwrap();
    assert_eq!(
        home,
        std::path::PathBuf::from(std::env::var_os("USERPROFILE").unwrap())
    );
    for folder in [
        KnownFolder::Desktop,
        KnownFolder::Documents,
        KnownFolder::Downloads,
    ] {
        assert!(folders.resolve(folder).unwrap().is_absolute());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn known_folders_native_environment_is_read_only_on_resolve() {
    let config = tempfile::tempdir().unwrap();
    std::fs::write(
        config.path().join("user-dirs.dirs"),
        b"XDG_DOWNLOAD_DIR=\"$HOME/Transfers\"\n",
    )
    .unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "known_folders::known_folders_native_child"])
        .env("QUICKTHORN_KNOWN_FOLDER_CHILD", "1")
        .env("HOME", config.path())
        .env("XDG_CONFIG_HOME", config.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(!config.path().join("Transfers").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn known_folders_native_child() {
    if std::env::var_os("QUICKTHORN_KNOWN_FOLDER_CHILD").is_none() {
        return;
    }
    let folders = OsKnownFolders;
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    assert_eq!(folders.resolve(KnownFolder::Home).unwrap(), home);
    assert_eq!(
        folders.resolve(KnownFolder::Downloads).unwrap(),
        home.join("Transfers")
    );
}
