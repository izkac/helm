#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use quickthorn_platform::shell_hook::{
    detect_shells, install_block, remove_block, render_block_with_cli, RootedShellProfileStore,
    ShellHookKind, ShellProfileStore, MARKER_END, MARKER_START,
};

const ALL: [ShellHookKind; 5] = [
    ShellHookKind::Pwsh,
    ShellHookKind::WindowsPowerShell,
    ShellHookKind::Bash,
    ShellHookKind::Zsh,
    ShellHookKind::Fish,
];

#[test]
fn every_snippet_embeds_the_cli_path_and_keeps_markers() {
    let cli = Path::new("C:\\Program Files\\Quickthorn's\\quickthorn-cli.exe");
    for shell in ALL {
        let block = render_block_with_cli(shell, Some(cli));
        assert!(block.starts_with(MARKER_START) && block.ends_with(MARKER_END));
        assert!(
            block.contains("quickthorn-cli"),
            "{shell:?} keeps a PATH fallback"
        );
        let (installed, _) = install_block(b"echo mine\n", &block).unwrap();
        let (removed, _) = remove_block(&installed).unwrap();
        assert_eq!(removed, b"echo mine\n");
    }
    let pwsh = render_block_with_cli(ShellHookKind::WindowsPowerShell, Some(cli));
    assert!(
        pwsh.contains("'C:\\Program Files\\Quickthorn''s\\quickthorn-cli.exe'"),
        "{pwsh}"
    );
    let bash = render_block_with_cli(ShellHookKind::Bash, Some(cli));
    assert!(
        bash.contains("'C:/Program Files/Quickthorn'\\''s/quickthorn-cli.exe'"),
        "{bash}"
    );
    assert!(bash.contains("--shell bash"));
    let zsh = render_block_with_cli(ShellHookKind::Zsh, Some(cli));
    assert!(zsh.contains("--shell zsh"));
    let fish = render_block_with_cli(ShellHookKind::Fish, Some(cli));
    assert!(
        fish.contains("'C:\\\\Program Files\\\\Quickthorn\\'s\\\\quickthorn-cli.exe'"),
        "{fish}"
    );
}

/// Runs where Claude Code and agents run it: Git Bash on Windows, `sh` elsewhere.
#[test]
fn bash_snippet_uses_the_absolute_cli_and_falls_back_to_path() {
    let shell = crate::support_shell::posix_shell();
    let dir = tempfile::tempdir().unwrap();
    let cli =
        crate::support_shell::fake_cli(dir.path(), "echo \"export QUICKTHORN_HOOK_SEEN='abs'\"");
    // A PATH with no `quickthorn-cli`, so the fallback finds nothing.
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let path = empty.to_string_lossy().into_owned();
    let path = path.as_str();
    let run = |block: String, path: &str| {
        let out = std::process::Command::new(&shell)
            .arg("-c")
            .arg(format!("{block}\necho \"[$QUICKTHORN_HOOK_SEEN]\""))
            .env("PATH", path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    assert_eq!(
        run(render_block_with_cli(ShellHookKind::Bash, Some(&cli)), path),
        "[abs]"
    );
    let missing = dir.path().join("gone");
    assert_eq!(
        run(
            render_block_with_cli(ShellHookKind::Bash, Some(&missing)),
            path
        ),
        "[]"
    );
}

/// Review 01: a profile running under `set -e` must go on past the hook when
/// neither the absolute path nor `quickthorn-cli` on PATH exists.
#[test]
fn bash_snippet_does_not_stop_a_set_e_profile() {
    let shell = crate::support_shell::posix_shell();
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let block = render_block_with_cli(ShellHookKind::Bash, Some(&dir.path().join("gone")));
    let out = std::process::Command::new(&shell)
        .arg("-c")
        .arg(format!("set -e\n{block}\necho after"))
        .env("PATH", &empty)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "after");
}

#[test]
fn detection_follows_path_and_profiles() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let exe = |name: &str| {
        let file = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        std::fs::write(bin.join(file), b"").unwrap();
    };
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let path = std::env::join_paths([&bin]).unwrap();

    let none = detect_shells(Some(&path), Some(&home));
    assert_eq!(
        none.contains(&ShellHookKind::WindowsPowerShell),
        cfg!(windows)
    );
    assert!(!none.contains(&ShellHookKind::Pwsh));
    assert!(!none.contains(&ShellHookKind::Bash));

    exe("pwsh");
    std::fs::write(home.join(".bashrc"), b"").unwrap();
    exe("fish");
    let some = detect_shells(Some(&path), Some(&home));
    assert!(some.contains(&ShellHookKind::Pwsh));
    assert!(some.contains(&ShellHookKind::Bash), "~/.bashrc counts");
    assert!(some.contains(&ShellHookKind::Fish));
    assert!(!some.contains(&ShellHookKind::Zsh));
}

#[test]
fn rooted_store_keeps_profiles_under_its_root() {
    let dir = tempfile::tempdir().unwrap();
    let store = RootedShellProfileStore::new(dir.path());
    let path = store
        .default_profile_path(ShellHookKind::WindowsPowerShell)
        .unwrap();
    assert!(path.starts_with(dir.path()));
    assert!(path.ends_with("Documents/WindowsPowerShell/Microsoft.PowerShell_profile.ps1"));
    store.write_profile_atomic(&path, b"x\n").unwrap();
    assert_eq!(store.read_profile(&path).unwrap().unwrap(), b"x\n");
}

#[cfg(windows)]
#[test]
fn windows_profiles_come_from_the_documents_known_folder() {
    use quickthorn_platform::known_folders::{KnownFolder, KnownFolders, OsKnownFolders};
    use quickthorn_platform::shell_hook::OsShellProfileStore;
    let documents = OsKnownFolders.resolve(KnownFolder::Documents).unwrap();
    let store = OsShellProfileStore::new();
    assert_eq!(
        store
            .default_profile_path(ShellHookKind::WindowsPowerShell)
            .unwrap(),
        documents
            .join("WindowsPowerShell")
            .join("Microsoft.PowerShell_profile.ps1")
    );
    assert_eq!(
        store.default_profile_path(ShellHookKind::Pwsh).unwrap(),
        documents
            .join("PowerShell")
            .join("Microsoft.PowerShell_profile.ps1")
    );
}
